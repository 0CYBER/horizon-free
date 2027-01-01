//! Nether portals for the player and the other entities:
//! `Entity.setAsInsidePortal` / `handlePortal` with `PortalProcessor`,
//! `NetherPortalBlock.getPortalTransitionTime` and `getPortalDestination`
//! (`PortalForcer` through `horizon_world::level::portal_travel`), and
//! `LocalPlayer.handlePortalTransitionEffect`. Items and mobs also go through
//! End portals here (`EndPortalBlock.entityInside` / `getPortalDestination`);
//! the player's End portals are game/world/end.rs's.
//!
//! A server keeps one level per dimension. Entity portal processes and
//! cooldowns follow their level; shared `Arrival`s hold each traveller's
//! saved compound until its destination chunks are loaded.
use super::entity::{Entity as _, entity_lists_of, for_each_entity};
use super::{Dim, Game, Result, Screen};
use horizon_client::fast_hash::{FxHashMap, FxHashSet};
use horizon_client::mobs::{Species, spawn_rules};
use horizon_client::nether_portal::{ENTITY_DELAY, PortalState};
use horizon_client::world::PendingEntity;
use horizon_core::{
    geometry::{Aabb, Axis, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::level::flags as level_flags;
use std::collections::HashMap;
use {
    horizon_core::nbt::Tag,
    horizon_world::level::portal_travel::{
        BorderBounds, FoundRectangle, closest_portal, collision_free_position, exit_position,
        largest_rectangle_around, relative_position,
    },
};

#[path = "nether_portal/respawn_attributes.rs"]
mod respawn_attributes;

#[path = "nether_portal/portal_destination.rs"]
mod portal_destination;

/// `Player.getDimensionChangingDelay`.
pub(super) const PLAYER_DELAY: i32 = 10;
/// `VehicleEntity.getDimensionChangingDelay`: boats and minecarts.
const VEHICLE_DELAY: i32 = 10;
/// `Projectile.getDimensionChangingDelay`.
const PROJECTILE_DELAY: i32 = 2;

/// Where in its portal a traveller stood, and where its exit is to be found.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    pub(super) dim: Dim,
    /// The border-clamped, scaled position (`approximateExitPos`).
    pub(super) approximate: BlockPos,
    entry_x_axis: bool,
    offset: Vec3,
    width: f32,
    height: f32,
    /// Through an End portal: `approximate` is the End's spawn point, or the
    /// shared spawn in its own level.
    pub(super) end: bool,
    /// Into the End from elsewhere (`from != End`): the arrival builds the
    /// platform at the End's spawn point and faces west. Out of the End,
    /// even back into it when the shared spawn is there, vanilla builds no
    /// platform and lands the entity by `adjustSpawnLocation`.
    end_entry: bool,
}

impl Plan {
    /// `EndPortalBlock.getPortalDestination` for an entity other than a
    /// player in `from`: the End's spawn point, or out of the End the
    /// shared spawn's level (`respawnData.dimension()`) at `world_spawn`.
    fn end_portal(
        from: Dim,
        spawn_dim: Dim,
        world_spawn: BlockPos,
        width: f32,
        height: f32,
    ) -> Self {
        let (dim, approximate) = if from == Dim::End {
            (spawn_dim, world_spawn)
        } else {
            let [x, y, z] = super::end::END_SPAWN;
            (Dim::End, BlockPos::new(x, y, z))
        };
        Self {
            dim,
            approximate,
            entry_x_axis: true,
            offset: Vec3::ZERO,
            width,
            height,
            end: true,
            end_entry: from != Dim::End,
        }
    }
}

/// An entity on its way to a dimension that isn't loaded.
#[derive(Debug)]
enum TransferredArrivalState {
    Entity(super::entity_initialization::TransferredEntityState),
    VehicleTree(super::persist::TransferredVehicleTree),
}

#[derive(Debug)]
struct Arrival {
    /// Teleport-only state; deliberately absent from arrival_tag.
    tnt_used_portal: bool,
    /// In-memory wait before retrying a missing exit, not the entity's portal cooldown.
    retry_ticks: u32,
    plan: Plan,
    tag: Tag,
    transferred: Option<TransferredArrivalState>,
    /// Its entry in the server's list of arrivals, without which it doesn't land.
    ticket: super::region_arrivals::Ticket,
}

/// Entity portal processes and both palette indexes belong to a dimension.
/// The player's own process and journeys between dimensions do not.
#[derive(Default)]
pub(super) struct LevelPortals {
    /// Items and mobs, by entity id.
    pub(super) entities: HashMap<u32, PortalState>,
    /// Per-chunk portal palette masks, kept across ticks (portal_sections).
    pub(super) sections: horizon_client::portal_sections::PortalSections,
    /// The same for the states a player's own portal pass reads (`tick_server_travel`: a Nether portal, an End
    /// portal, an End gateway), kept per level like `sections`.
    pub(super) travel_sections: horizon_client::portal_sections::PortalSections,
}

impl LevelPortals {
    pub(super) fn invalidate_sections(&mut self) {
        self.sections.clear();
        self.travel_sections.clear();
    }

    pub(super) fn forget_chunk(&mut self, key: &(i32, i32)) {
        self.sections.remove(key);
        self.travel_sections.remove(key);
    }

    pub(super) fn trim(&mut self) {
        self.sections.trim();
        self.travel_sections.trim();
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.sections.shrink_to_fit();
        self.travel_sections.shrink_to_fit();
    }
}
/// The nether portal state of the world (`Game::portals`).
#[derive(Default)]
pub(super) struct Portals {
    /// The player's.
    pub(super) player: PortalState,
    /// `LocalPlayer.portalProcess.isInsidePortalThisTick`.
    client_inside: bool,
    /// Whether the last tick's `handlePortalTransitionEffect` found the
    /// player inside a nether portal: it closes any screen opened meanwhile.
    client_was_inside: bool,
    pub(super) level: LevelPortals,
    /// Positions before this tick's moves, by entity id.
    pub(super) before: FxHashMap<u32, Vec3>,
    /// End portal contacts on accepted boat packet moves, before the entity
    /// tick snapshots the boats' positions. Kept until the normal portal pass
    /// so those contacts don't advance the portal processor a tick early.
    boat_end_contacts: FxHashMap<u32, (Dim, BlockPos)>,
    /// The projectiles whose flight met a portal this tick: its block, and the
    /// way through it unless a mod refused. `Entity.handlePortal` runs in the
    /// flight, so this is settled there (`may_leave_by`) and the pass that sends
    /// the entities on goes by it.
    met: FxHashMap<u32, (BlockPos, Option<Plan>)>,
    arrivals: Vec<Arrival>,
    /// The vehicles server players ride that went through a portal this
    /// tick, in their level, with their entry: they carry their riders
    /// (`tick_server_travel`).
    carrying: Vec<(Dim, u32, BlockPos)>,
    /// What a carrying minecart moved by when its portal was handled, at the
    /// start of its tick: its motion is what crosses (`arrive_vehicle`).
    pub(super) carried_motion: HashMap<u32, Vec3>,
    /// The cooldown a carrying vehicle left with. Vanilla's copy arrives in
    /// the same tick (`Entity.restoreFrom`), so the source level ticking
    /// while the destination loads must not run it down.
    pub(super) carried_cooldown: HashMap<u32, i32>,
    /// Where a carrying vehicle stood then: its plan is taken from there
    /// (`vehicle_plan`), as vanilla's is, not from where its rider's own tick
    /// has moved it on to since.
    pub(super) carried_at: HashMap<u32, Vec3>,
    /// The ones among them that the mods let go in their flight (`may_leave_by`): they are not asked again.
    pub(super) carried_allowed: FxHashSet<u32>,
    loaded: bool,
    /// Arrivals this game has put with the entities its next `spawn_loaded_entities` adds.
    joining: Vec<super::region_arrivals::Ticket>,
    /// A save the server's game has written its part of: its number on the server's list of arrivals, and the round
    /// the regions were asked for.
    saving: Option<(u64, u64)>,
    /// Why the saved arrivals did not read: their file is kept before a new one takes its name.
    unreadable: Option<String>,
    /// The attributes a respawn hands from the old player to the new one.
    pub(super) respawn_attributes: respawn_attributes::RespawnAttributes,
}

fn rotate_y(v: Vec3, degrees: f32) -> Vec3 {
    // Vec3.yRot((float)Math.toRadians(degrees))
    let angle = f64::from(degrees.to_radians());
    let (cos, sin) = (
        f64::from(horizon_core::geometry::trig::cos(angle)),
        f64::from(horizon_core::geometry::trig::sin(angle)),
    );
    Vec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}
/// Whether a projectile is an arrow, which goes through a portal like the
/// other entities.
pub(super) fn is_arrow(p: &horizon_client::projectiles::Projectile) -> bool {
    matches!(
        p.kind,
        horizon_client::projectiles::ProjectileKind::Arrow { .. }
    )
}
/// The projectiles besides arrows that a portal sends on: those a chunk saves.
/// A pearl then takes its owner to the level it lands in (`pearl_takes_owner`).
pub(super) fn is_portal_projectile(p: &horizon_client::projectiles::Projectile) -> bool {
    !is_arrow(p) && horizon_client::entity_nbt::saved_with_chunk(p)
}
/// The player a flying ender pearl belongs to.
pub(super) fn pearl_owner(p: &horizon_client::projectiles::Projectile) -> Option<[i32; 4]> {
    let pearl = p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl;
    p.owner_uuid.filter(|_| pearl)
}
/// Which of a tick's portal passes: a kind takes part in the one that comes
/// where its own tick calls `Entity.handlePortal`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PortalPass {
    /// Before anything moves ([`Entity::portal_opens_tick`]).
    Opening,
    /// Before the items, mobs and other projectiles move.
    BeforeMove,
    /// After the projectiles moved ([`Entity::portal_after_move`]).
    AfterMove,
}
/// Width and height of a projectile that goes through a portal.
pub(super) fn projectile_box(p: &horizon_client::projectiles::Projectile) -> (f32, f32) {
    let [w, h, _] = p.dims();
    (w, h)
}
/// `Entity.calculatePassengerTransition`: the riders of `tag`, and
/// theirs, keep their place on the vehicle: they move by
/// what it moved and turn by what it turned, pitch included (leaving the End
/// adds the world spawn's pitch to vehicle and riders alike).
fn move_passengers(tag: &mut Tag, by: Vec3, turn: [f32; 2]) {
    horizon_client::entity_nbt::for_each_rider(tag, |rider| {
        if let Some(at) = horizon_client::entity_nbt::position(rider)
            && let Tag::Compound(r) = rider
        {
            r.insert(
                "Pos".into(),
                doubles([at.x + by.x, at.y + by.y, at.z + by.z]),
            );
            let [yaw, pitch] = horizon_client::entity_nbt::rotation(rider);
            if let Tag::Compound(r) = rider {
                r.insert(
                    "Rotation".into(),
                    Tag::List(vec![
                        Tag::Float((yaw + turn[0]).to_bits()),
                        Tag::Float((pitch + turn[1]).clamp(-90.0, 90.0).to_bits()),
                    ]),
                );
            }
        }
        move_passengers(rider, by, turn);
    });
}
fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.iter().map(|v| Tag::Double(v.to_bits())).collect())
}
/// `Entity.collidedWithShapeMovingFrom` for a dimension box. Kept with the
/// original mod-facing signature; the game's AABB path uses `_box` below.
#[allow(dead_code)] // mod-facing signature; the game path uses _box
fn touches_end_portal(from: Vec3, to: Vec3, width: f32, height: f32, pos: BlockPos) -> bool {
    let half = f64::from(width) / 2.0;
    let start = Aabb::new(
        Vec3::new(from.x - half, from.y, from.z - half),
        Vec3::new(from.x + half, from.y + f64::from(height), from.z + half),
    );
    touches_end_portal_box(from, to, start, pos)
}

/// Whether the box `start` (the entity's box at `from`) moving to `to` meets
/// the End portal at `pos`: `Entity.collidedWithShapeMovingFrom` against its
/// entity-inside shape, y 6/16..12/16 of the block.
fn touches_end_portal_box(from: Vec3, to: Vec3, start: Aabb, pos: BlockPos) -> bool {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let shape = Aabb::new(
        Vec3::new(x, y + 0.375, z),
        Vec3::new(x + 1.0, y + 0.75, z + 1.0),
    );
    start.collided_along_vector(to.subtract(from), &[shape])
}
/// How an End portal changes an entity's yaw and pitch: into the End from
/// elsewhere it faces west (`Set(90)`) and keeps its pitch (`Turn(0)`); out of
/// the End both turn by the world spawn's angles.
pub(super) fn end_portal_angles(entry: bool, spawn: [f32; 2]) -> mod_api::PortalRotation {
    use mod_api::{PortalAngle, PortalRotation};
    if entry {
        // Direction.WEST.toYRot().
        PortalRotation::new(PortalAngle::Set(90.0), PortalAngle::Turn(0.0))
    } else {
        PortalRotation::new(PortalAngle::Turn(spawn[0]), PortalAngle::Turn(spawn[1]))
    }
}
/// `PositionMoveRotation.calculateAbsolute` for an End portal's transition
/// of an entity facing `[yaw, pitch]`: into the End from elsewhere it faces
/// west and keeps its pitch (`Relative.X_ROT`); out of it (the departure
/// branch, even back into the End) both turn by the world spawn's angles
/// (`Relative.ROTATION`). The pitch stays within ±90.
fn end_portal_rotation(entry: bool, [yaw, pitch]: [f32; 2], spawn: [f32; 2]) -> [f32; 2] {
    let apply = |current: f32, angle: mod_api::PortalAngle| match angle {
        mod_api::PortalAngle::Turn(d) => current + d,
        mod_api::PortalAngle::Set(v) => v,
        _ => current,
    };
    let rot = end_portal_angles(entry, spawn);
    [
        apply(yaw, rot.yaw),
        apply(pitch, rot.pitch).clamp(-90.0, 90.0),
    ]
}
/// Apply a resolved destination to the entity tree without resetting its cooldown.
pub(super) fn set_arrival_pose(
    tag: &mut Tag,
    at: Vec3,
    motion: Vec3,
    [yaw, pitch]: [f32; 2],
    turn: [f32; 2],
) {
    if let Some(was) = horizon_client::entity_nbt::position(tag) {
        move_passengers(tag, at.subtract(was), turn);
    }
    if let Tag::Compound(c) = tag {
        c.insert("Pos".into(), doubles([at.x, at.y, at.z]));
        c.insert("Motion".into(), doubles([motion.x, motion.y, motion.z]));
        c.insert(
            "Rotation".into(),
            Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())]),
        );
        // PortalCooldown keeps what setPortalCooldown gave it before
        // the teleport (`send_through_portal`), copied by restoreFrom.
    }
}

/// A waiting entity as `horizon_portal_arrivals.dat` keeps it.
fn arrival_tag(a: &Arrival) -> Tag {
    let p = &a.plan;
    Tag::compound([
        ("dimension", Tag::String(p.dim.id().into())),
        ("x", Tag::Int(p.approximate.x)),
        ("y", Tag::Int(p.approximate.y)),
        ("z", Tag::Int(p.approximate.z)),
        ("x_axis", Tag::Int(i32::from(p.entry_x_axis))),
        ("right", Tag::Double(p.offset.x.to_bits())),
        ("up", Tag::Double(p.offset.y.to_bits())),
        ("forward", Tag::Double(p.offset.z.to_bits())),
        ("width", Tag::Float(p.width.to_bits())),
        ("height", Tag::Float(p.height.to_bits())),
        ("end", Tag::Int(i32::from(p.end))),
        ("end_entry", Tag::Int(i32::from(p.end_entry))),
        ("entity", a.tag.clone()),
    ])
}
/// [`arrival_tag`] of an entity that leaves the level `from`, with that level and the chunk it left. Files from
/// before these fields don't have them, and nothing reads them yet.
fn departure_tag(a: &Arrival, from: Dim) -> Tag {
    let mut saved = arrival_tag(a);
    if let Tag::Compound(fields) = &mut saved {
        fields.insert("from_dimension".into(), Tag::String(from.id().into()));
        if let Some(at) = horizon_client::entity_nbt::position(&a.tag) {
            let (x, z) = Game::chunk_of(at);
            fields.insert("from_chunk_x".into(), Tag::Int(x));
            fields.insert("from_chunk_z".into(), Tag::Int(z));
        }
    }
    saved
}
/// The waiting entity `arrival_tag` wrote.
fn arrival_from_tag(a: &Tag) -> Option<Arrival> {
    let int = |k: &str| match a.get(k) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    };
    let float = |k: &str| match a.get(k) {
        Some(Tag::Float(v)) => Some(f32::from_bits(*v)),
        _ => None,
    };
    let double = |k: &str| match a.get(k) {
        Some(Tag::Double(v)) => Some(f64::from_bits(*v)),
        _ => None,
    };
    // A level of a mod or a data pack that is not there now: the entity waits in the file until it is back.
    let dim = horizon_client::save::text(a.get("dimension"))?;
    let dim = Dim::exists(&dim).then(|| Dim::from_id(&dim))?;
    let (Some(x), Some(y), Some(z), Some(tag)) = (int("x"), int("y"), int("z"), a.get("entity"))
    else {
        return None;
    };
    let end = int("end").unwrap_or(0) != 0;
    // Archives written before `end_entry` existed only reached the End as
    // entries, at its spawn point.
    let [ex, ey, ez] = super::end::END_SPAWN;
    let end_entry = int("end_entry")
        .map(|v| v != 0)
        .unwrap_or(end && dim == Dim::End && (x, y, z) == (ex, ey, ez));
    Some(Arrival {
        tnt_used_portal: false,
        retry_ticks: 0,
        transferred: None,
        ticket: Default::default(),
        plan: Plan {
            dim,
            approximate: BlockPos::new(x, y, z),
            entry_x_axis: int("x_axis").unwrap_or(1) != 0,
            offset: Vec3::new(
                double("right").unwrap_or(0.5),
                double("up").unwrap_or(0.0),
                double("forward").unwrap_or(0.0),
            ),
            width: float("width").unwrap_or(0.25),
            height: float("height").unwrap_or(0.25),
            end,
            end_entry,
        },
        tag: tag.clone(),
    })
}

/// Keep an explicitly captured counter. Old archives without a positive counter
/// retain the historical fallback; their migration needs separate evidence.
fn preserve_arrival_cooldown(tag: &mut Tag) {
    if let Tag::Compound(fields) = tag
        && !matches!(fields.get(&"PortalCooldown".into()), Some(Tag::Int(delay)) if *delay > 0)
    {
        fields.insert("PortalCooldown".into(), Tag::Int(ENTITY_DELAY));
    }
}

/// What the search for an existing exit portal found
/// (`PortalForcer.findClosestPortalPosition`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::game) enum ExitSearch {
    /// The nearest portal, with every chunk its rectangle can touch loaded,
    /// and the rectangle around it.
    Found(BlockPos, FoundRectangle),
    /// The nearest portal's rectangle reaches a chunk the level has not
    /// loaded: the search read the block from disk (`portal_blocks`), and the
    /// world would answer air there (`getLargestRectangleAround`).
    Unloaded(BlockPos, Vec<(i32, i32)>),
    /// No portal within reach.
    NoPortal,
}

/// The chunks `largest_rectangle_around` can touch around `found`: the
/// rectangle contains `found`, so its widest row is the horizontal run of
/// portal blocks through `found` at its own height. Until the portal axis is
/// read from its loaded chunk, both horizontal runs count. The position that
/// ends a run is read to stop the rectangle, so its chunk is included too.
fn exit_rectangle_chunks(portals: &[BlockPos], found: BlockPos) -> Vec<(i32, i32)> {
    let mut chunks = vec![(found.x >> 4, found.z >> 4)];
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let mut p = found;
        for _ in 0..21 {
            p = BlockPos::new(p.x + dx, p.y, p.z + dz);
            let chunk = (p.x >> 4, p.z >> 4);
            if !chunks.contains(&chunk) {
                chunks.push(chunk);
            }
            if !portals.contains(&p) {
                break;
            }
        }
    }
    chunks.sort_unstable();
    chunks
}

/// The chunks `rectangle` covers: `axis1_size` runs along X for an X-axis
/// portal, else along Z; the other horizontal axis is the portal plane.
fn rectangle_chunks(rectangle: FoundRectangle, x_axis: bool) -> Vec<(i32, i32)> {
    let (x0, x1, z0, z1) = if x_axis {
        (
            rectangle.min_corner.x,
            rectangle.min_corner.x + rectangle.axis1_size - 1,
            rectangle.min_corner.z,
            rectangle.min_corner.z,
        )
    } else {
        (
            rectangle.min_corner.x,
            rectangle.min_corner.x,
            rectangle.min_corner.z,
            rectangle.min_corner.z + rectangle.axis1_size - 1,
        )
    };
    let mut chunks = Vec::new();
    for z in (z0 >> 4)..=(z1 >> 4) {
        for x in (x0 >> 4)..=(x1 >> 4) {
            chunks.push((x, z));
        }
    }
    chunks
}

/// Where a plan's exit is (`NetherPortalBlock.getExitPortal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Exit {
    /// The rectangle the traveller lands in.
    Found(FoundRectangle),
    /// The nearest portal's rectangle reaches a chunk that is not loaded or
    /// lit: wait for it.
    Waiting,
    /// No portal was found and `createPortal` could not build one.
    Missing,
}

/// One open level's world and border (the level in place or a parked one),
/// for portal planning, search and arrival calculations shared between
/// dimension travel and `LevelRef::portal_destination`.
pub(super) struct PortalSide<'a> {
    pub(super) dim: Dim,
    pub(super) world: &'a horizon_client::world::World,
    pub(super) border: BorderBounds,
}

fn portal_rect_fits_i32(pos: BlockPos) -> bool {
    pos.x.checked_add(21).is_some()
        && pos.x.checked_sub(21).is_some()
        && pos.y.checked_add(21).is_some()
        && pos.y.checked_sub(21).is_some()
        && pos.z.checked_add(21).is_some()
        && pos.z.checked_sub(21).is_some()
}

impl Portals {
    pub(super) fn exchange_pending(&self) -> bool {
        !self.arrivals.is_empty() || !self.carrying.is_empty() || !self.boat_end_contacts.is_empty()
    }
}

include!("nether_portal/exit.rs");
include!("nether_portal/travel.rs");
include!("nether_portal/arrivals.rs");

#[cfg(test)]
#[path = "tests/portal_spawn_tests.rs"]
mod portal_spawn_tests;

#[cfg(test)]
#[path = "tests/exit_search_tests.rs"]
pub(in crate::game) mod exit_search_tests;

#[cfg(test)]
#[path = "nether_portal/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/portal_cooldown_tests.rs"]
mod cooldown_tests;
#[cfg(test)]
#[path = "tests/portal_persistence_tests.rs"]
mod persistence_tests;

#[cfg(test)]
#[path = "nether_portal/arrival_effects_tests.rs"]
pub(in crate::game) mod arrival_effects_tests;

#[cfg(test)]
#[path = "nether_portal/arrival_list_tests.rs"]
mod arrival_list_tests;

#[cfg(test)]
#[path = "tests/nether_portal_stand_tests.rs"]
mod stand_tests;

#[cfg(test)]
#[path = "tests/nether_portal_region_border_tests.rs"]
mod region_border_tests;

#[cfg(test)]
#[path = "nether_portal/mob_rider_tests.rs"]
mod mob_rider_tests;
