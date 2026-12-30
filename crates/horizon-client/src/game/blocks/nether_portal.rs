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
use horizon_client::fast_hash::FxHashMap;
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

#[cfg(test)]
#[path = "tests/portal_spawn_tests.rs"]
mod portal_spawn_tests;

#[cfg(test)]
#[path = "tests/exit_search_tests.rs"]
mod exit_search_tests;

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

impl Game<'_> {
    /// Open level `dim` (in place or parked), without opening or reading from save.
    pub(super) fn portal_side(&self, dim: Dim) -> Option<PortalSide<'_>> {
        let world = if dim == self.dim {
            &self.world
        } else {
            self.levels.parked_world(dim)?
        };
        Some(PortalSide {
            dim,
            world,
            border: self.border_bounds_of(dim),
        })
    }
    /// The world border's extent.
    pub(super) fn border_bounds(&self) -> BorderBounds {
        self.border_bounds_of(self.dim)
    }
    /// The extent of `dim`'s own border (`ServerLevel.getWorldBorder`), the level in place or a
    /// parked one.
    fn border_bounds_of(&self, dim: Dim) -> BorderBounds {
        let [min_x, min_z, max_x, max_z] = self.border_of(dim).bounds();
        BorderBounds {
            min_x,
            min_z,
            max_x,
            max_z,
        }
    }
    /// `ServerLevel.isAllowedToEnterPortal`.
    pub(super) fn may_enter(&self, target: Dim) -> bool {
        target != Dim::Nether
            || self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ALLOW_ENTERING_NETHER_USING_PORTALS)
    }
    /// The plan of an entity of `width` by `height` at `at` going through the
    /// portal at `entry` (`getDimensionTransitionFromExit` and the scaled,
    /// clamped exit of `getPortalDestination`).
    pub(super) fn portal_plan(
        &self,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        let side = self.portal_side(self.dim).expect("active level is open");
        self.portal_plan_in(&side, entry, at, width, height, reset_forward, false)
            .expect("travel portal_plan ignores unloaded chunks")
    }
    /// [`Self::portal_plan`] reading `side` (in place or parked). When `loaded_only`
    /// is true, any unloaded chunk probed by the entry rectangle (or coordinates
    /// at the ends of `i32`) returns [`mod_api::PortalError::ChunksNotLoaded`].
    pub(super) fn portal_plan_in(
        &self,
        side: &PortalSide<'_>,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
        loaded_only: bool,
    ) -> std::result::Result<Plan, mod_api::PortalError> {
        let target = if side.dim == Dim::Nether {
            Dim::Overworld
        } else {
            Dim::Nether
        };
        let state = side.world.block(entry.x, entry.y, entry.z);
        let b = self.res.behaviours();
        let (entry_x_axis, offset) = match b.portal_axis(state) {
            Some(x_axis) => {
                if loaded_only && !portal_rect_fits_i32(entry) {
                    return Err(mod_api::PortalError::ChunksNotLoaded);
                }
                let mut missing_chunk = false;
                let area = largest_rectangle_around(
                    entry,
                    if x_axis { Axis::X } else { Axis::Z },
                    21,
                    Axis::Y,
                    21,
                    |p| {
                        if loaded_only && !side.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                            missing_chunk = true;
                            return false;
                        }
                        side.world.block(p.x, p.y, p.z) == state
                    },
                );
                if missing_chunk {
                    return Err(mod_api::PortalError::ChunksNotLoaded);
                }
                let mut offset = relative_position(area, x_axis, at, width, height);
                if reset_forward {
                    offset.z = 0.0;
                }
                (x_axis, offset)
            }
            None => (true, Vec3::new(0.5, 0.0, 0.0)),
        };
        // DimensionType.getTeleportationScale: the coordinate scales of the two levels.
        let scale = horizon_world::dimension_type::DimensionFacts::teleportation_scale(
            self.dimension_type_of(side.dim),
            self.dimension_type_of(target),
        );
        Ok(Plan {
            dim: target,
            // getPortalDestination clamps to the border of the level it leads to.
            approximate: self
                .border_bounds_of(target)
                .clamp(at.x * scale, at.y, at.z * scale),
            entry_x_axis,
            offset,
            width,
            height,
            end: false,
            end_entry: false,
        })
    }
    /// Whether entity `id` may take `plan`'s portal: the rule on entering its
    /// dimension, then the mods (`entity_travel_to_dimension`).
    fn may_travel_through(&mut self, id: u32, plan: &Plan) -> bool {
        self.may_enter(plan.dim)
            && self.entity_may_travel(
                id,
                plan.dim,
                super::server_travel::TravelCause::of_plan(plan),
            )
    }
    /// `ThrownEnderpearl.canTeleport`: out of the End into the Overworld a
    /// pearl goes only once its owner, a player on the server, saw the credits.
    fn pearl_may_leave_the_end(&self, id: u32, plan: &Plan) -> bool {
        let pearl = self.creatures.projectiles.iter().find(|p| p.id == id);
        self.pearl_owner_may_leave_the_end(pearl.and_then(pearl_owner), plan)
    }
    fn pearl_owner_may_leave_the_end(&self, owner: Option<[i32; 4]>, plan: &Plan) -> bool {
        if self.dim != Dim::End || plan.dim != Dim::Overworld {
            return true;
        }
        let Some((owner, host)) = owner.zip(self.lan.as_ref()) else {
            return true;
        };
        let owner = horizon_client::lan::playerdata::ints_uuid(owner);
        host.hub
            .guests
            .iter()
            .find(|g| g.uuid == owner)
            .map(|g| g.seen_credits)
            .or_else(|| {
                host.hub
                    .roster_other_place(None, Some(owner))
                    .map(|(_, _, place)| place.seen_credits)
            })
            .unwrap_or(true)
    }
    /// The plan of an item or mob going through the portal block at `entry`:
    /// an End portal's fixed destination, else the Nether portal's.
    fn entity_plan(
        &self,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        if !self.is_end_portal(self.world.block(entry.x, entry.y, entry.z)) {
            return self.portal_plan(entry, at, width, height, reset_forward);
        }
        let spawn = self.level.world_spawn.unwrap_or_else(|| {
            self.spawn.map_or([0, 64, 0], |s| {
                [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32]
            })
        });
        Plan::end_portal(
            self.dim,
            Dim::from_id(self.level.spawn_dimension()),
            BlockPos::new(spawn[0], spawn[1], spawn[2]),
            width,
            height,
        )
    }
    fn is_end_portal(&self, state: horizon_world::registry::BlockStateId) -> bool {
        &*self.res.facts().get(state).name == "minecraft:end_portal"
    }
    /// Where an item or mob through an End portal lands once `plan`'s level
    /// has loaded around it: into the End, the bottom centre of its spawn
    /// point, above the platform built below it
    /// (`EndPlatformFeature.createEndPlatform`); out of the End, the top of
    /// the shared spawn's column (`Entity.adjustSpawnLocation`). A shared
    /// spawn in the End itself is still a departure: no platform is built
    /// there, so the column top is the landing, as vanilla's is.
    fn end_portal_exit(&mut self, plan: &Plan) -> Vec3 {
        let p = plan.approximate;
        let centre = Vec3::new(f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5);
        if plan.dim == Dim::End && plan.end_entry {
            // In the End the arrival only builds the platform: no spawn search.
            if let Err(e) = self.end_arrival(centre, &mut None, false) {
                log::error!("End platform: {e}");
            }
            return centre;
        }
        let y = self.motion_top(p.x, p.z);
        Vec3::new(centre.x, f64::from(y), centre.z)
    }
    /// The nether portal blocks of the chunks within `radius` of `center`
    /// (the points of interest `PortalForcer` searches): loaded chunks as
    /// they are, the others as saved (each read once until it is saved again);
    /// chunks never generated have none.
    fn portal_blocks(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let side = self.portal_side(self.dim).expect("active level is open");
        self.portal_blocks_in(&side, center, radius, true)
            .unwrap_or_default()
    }
    /// [`Self::portal_blocks`] over `side` (in place or parked). When
    /// `include_saved` is false, any unloaded chunk in the search square (or
    /// coordinates at the ends of `i32`) returns [`mod_api::PortalError::ChunksNotLoaded`].
    pub(super) fn portal_blocks_in(
        &self,
        side: &PortalSide<'_>,
        center: BlockPos,
        radius: i32,
        include_saved: bool,
    ) -> std::result::Result<Vec<BlockPos>, mod_api::PortalError> {
        let b = self.res.behaviours();
        let is_portal = |state| b.portal_axis(state).is_some();
        let chunk_radius = radius.div_euclid(16) + 1;
        let (cx, cz) = (center.x >> 4, center.z >> 4);
        let (Some(x0), Some(x1), Some(z0), Some(z1)) = (
            cx.checked_sub(chunk_radius),
            cx.checked_add(chunk_radius),
            cz.checked_sub(chunk_radius),
            cz.checked_add(chunk_radius),
        ) else {
            return Err(mod_api::PortalError::ChunksNotLoaded);
        };
        let mut out = Vec::new();
        for z in z0..=z1 {
            for x in x0..=x1 {
                // With a chunk alias the chunk is kept, and saved, at its stored position and names
                // its blocks there: they move to the alias searched, or a portal at an alias was
                // somewhere else and the way back built another.
                let (sx, sz) = side.world.chunks.canonical((x, z));
                let found = match side.world.chunks.get(&(sx, sz)) {
                    Some(c) => c.blocks_where(is_portal),
                    None if include_saved => self
                        .save
                        .saved_portal_blocks(
                            sx,
                            sz,
                            &self.pack.assets.registry,
                            world_biomes!(self),
                            is_portal,
                        )
                        .to_vec(),
                    None => return Err(mod_api::PortalError::ChunksNotLoaded),
                };
                let (dx, dz) = ((x - sx) * 16, (z - sz) * 16);
                out.extend(
                    found
                        .into_iter()
                        .map(|p| BlockPos::new(p.x + dx, p.y, p.z + dz)),
                );
            }
        }
        Ok(out)
    }
    /// `PortalForcer.findClosestPortalPosition` and the rectangle around it,
    /// for `plan` in the loaded dimension; builds nothing. A `Game` method
    /// keeps its name and signature (a mod point): this is
    /// [`Self::search_exit_portal`] for a caller that only needs the portal
    /// and its rectangle, and sees `None` while a chunk is still unloaded.
    #[allow(dead_code)]
    pub(in crate::game) fn find_exit_portal(
        &mut self,
        plan: &Plan,
    ) -> Option<(BlockPos, FoundRectangle)> {
        match self.search_exit_portal(plan) {
            ExitSearch::Found(found, rectangle) => Some((found, rectangle)),
            ExitSearch::Unloaded(..) | ExitSearch::NoPortal => None,
        }
    }
    /// `find_exit_portal` with what the search found, including a portal
    /// whose rectangle reaches a chunk the level has not loaded.
    pub(in crate::game) fn search_exit_portal(&mut self, plan: &Plan) -> ExitSearch {
        let side = self.portal_side(self.dim).expect("active level is open");
        self.search_exit_portal_in(&side, plan, true)
            .unwrap_or(ExitSearch::NoPortal)
    }
    /// [`Self::search_exit_portal`] over `side` (in place or parked). When
    /// `include_saved` is false, reads loaded chunks only and returns
    /// [`mod_api::PortalError::ChunksNotLoaded`] if any chunk in the search
    /// radius or around the found portal's rectangle is unloaded.
    pub(super) fn search_exit_portal_in(
        &self,
        side: &PortalSide<'_>,
        plan: &Plan,
        include_saved: bool,
    ) -> std::result::Result<ExitSearch, mod_api::PortalError> {
        let to_nether = plan.dim == Dim::Nether;
        let radius = if to_nether { 16 } else { 128 };
        let portals = self.portal_blocks_in(side, plan.approximate, radius, include_saved)?;
        let (min_section, max_section) = if to_nether { (0, 15) } else { (-4, 19) };
        let Some(found) = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &side.border,
            min_section,
            max_section,
        ) else {
            return Ok(ExitSearch::NoPortal);
        };
        if include_saved {
            // `PoiManager.ensureLoadedAndValid` loads every chunk the search reads,
            // so `getBlockState(pos)` is the portal's block. Here the search also
            // reads saved chunks; until every chunk the rectangle can touch is in
            // the level the world answers air for the others, and the rectangle
            // would be clipped to the loaded part (`getLargestRectangleAround`).
            // Wait for all of them instead.
            let chunks = exit_rectangle_chunks(&portals, found);
            if chunks
                .iter()
                .any(|&(x, z)| !side.world.chunks.contains_key(&(x, z)))
            {
                return Ok(ExitSearch::Unloaded(found, chunks));
            }
        } else if !portal_rect_fits_i32(found) {
            return Err(mod_api::PortalError::ChunksNotLoaded);
        }
        let state = side.world.block(found.x, found.y, found.z);
        let x_axis = self.res.behaviours().portal_axis(state).unwrap_or(true);
        let mut missing_chunk = false;
        let rectangle = largest_rectangle_around(
            found,
            if x_axis { Axis::X } else { Axis::Z },
            21,
            Axis::Y,
            21,
            |p| {
                if !include_saved && !side.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                    missing_chunk = true;
                    return false;
                }
                side.world.block(p.x, p.y, p.z) == state
            },
        );
        if missing_chunk {
            return Err(mod_api::PortalError::ChunksNotLoaded);
        }
        Ok(ExitSearch::Found(found, rectangle))
    }
    /// Build a nether exit portal in `plan.dim` (which must already be open,
    /// in place or parked) via `PortalForcer.createPortal`, and fire
    /// `portal_create`. Places no portal ticket.
    pub(super) fn create_exit_portal(&mut self, plan: &Plan) -> Option<FoundRectangle> {
        let target = plan.dim;
        // `PortalForcer.createPortal` caps the search at the destination
        // level's `getLogicalHeight` (its dimension type's `logical_height`),
        // which a data pack can give a different value than vanilla's.
        let logical = self.level_shapes.get(target.id()).logical_height;
        let border = self.border_bounds_of(target);
        let (approximate, x_axis) = (plan.approximate, plan.entry_x_axis);
        let switched = target != self.dim;
        let previous = self.dim;
        if switched {
            self.levels.parked_world(target)?;
            self.enter_level(target).ok()?;
        }
        let created = self.with_level(|b, level, ticks| {
            if level.debug && !level.client_side {
                return None;
            }
            b.create_portal(level, ticks, approximate, x_axis, &border, logical)
        });
        let _ = self.process_level_events();
        if switched {
            let _ = self.enter_level(previous);
        }
        let exit = created?;
        let corner = exit.min_corner;
        self.native_portal_create(target.id(), [corner.x, corner.y, corner.z]);
        Some(exit)
    }
    /// The exit portal of `plan` in the loaded dimension: the closest one
    /// within reach, else one built by `PortalForcer.createPortal`. A `Game`
    /// method keeps its name and signature (a mod point): this is
    /// [`Self::resolve_exit_portal`] for a caller that only needs the
    /// rectangle, and sees `None` while the exit is still loading.
    #[allow(dead_code)]
    pub(super) fn nether_exit_portal(&mut self, plan: &Plan) -> Option<FoundRectangle> {
        match self.resolve_exit_portal(plan) {
            Exit::Found(rectangle) => Some(rectangle),
            Exit::Waiting | Exit::Missing => None,
        }
    }
    /// `nether_exit_portal` with the answer: found, still loading, or
    /// impossible to build.
    pub(super) fn resolve_exit_portal(&mut self, plan: &Plan) -> Exit {
        match self.search_exit_portal(plan) {
            ExitSearch::Found(found, rectangle) => {
                // NetherPortalBlock.getExitPortal: the tickets go on the
                // chunks of the portal found. The exit can be far from
                // `plan.approximate`, so the arrival waits for the light of
                // the rectangle's own chunks, not only the approximate area.
                let state = self.world.block(found.x, found.y, found.z);
                let x_axis = self.res.behaviours().portal_axis(state).unwrap_or(true);
                let chunks = rectangle_chunks(rectangle, x_axis);
                for &chunk in &chunks {
                    self.place_portal_ticket(chunk);
                }
                if !chunks.iter().all(|&(x, z)| self.streaming.is_lit(x, z)) {
                    return Exit::Waiting;
                }
                return Exit::Found(rectangle);
            }
            ExitSearch::Unloaded(_, chunks) => {
                // `ensureLoadedAndValid`: these chunks are part of the search.
                // Their tickets keep the area loaded until the rectangle can
                // be read; the arrival waits for them.
                for chunk in chunks {
                    self.place_portal_ticket(chunk);
                }
                return Exit::Waiting;
            }
            ExitSearch::NoPortal => {}
        }
        let Some(exit) = self.create_exit_portal(plan) else {
            return Exit::Missing;
        };
        // A portal built for the entity: the ticket goes on the chunk it
        // arrives in (`TeleportTransition.PLACE_PORTAL_TICKET`).
        let (at, _) = self.arrival(plan, exit);
        self.place_portal_ticket(Self::chunk_of(at));
        Exit::Found(exit)
    }
    /// `ChunkPos.containing`: the chunk a position is in.
    pub(super) fn chunk_of(at: Vec3) -> (i32, i32) {
        ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
    }
    /// `Entity.placePortalTicket`: a `TicketType.PORTAL` ticket of radius 3
    /// on `chunk` in the level in place, which keeps the area running for 300
    /// ticks with no player in it (the entity that just came through ticks
    /// there, and goes back through the portal when its cooldown ends).
    /// Only a server holds levels with tickets of their own.
    pub(super) fn place_portal_ticket(&mut self, chunk: (i32, i32)) {
        if !self.options.execution_role.is_client() {
            self.tickets.add_portal(chunk);
        }
    }

    /// `NetherPortalBlock.createDimensionTransition`: the arrival position
    /// and the yaw turned by.
    pub(super) fn arrival(&self, plan: &Plan, exit: FoundRectangle) -> (Vec3, f32) {
        let side = self.portal_side(self.dim).expect("active level is open");
        let (at, rotation, _) = self
            .arrival_in(&side, plan, exit, false)
            .expect("travel arrival ignores unloaded chunks");
        (at, rotation)
    }
    /// [`Self::arrival`] over `side` (in place or parked), returning the arrival
    /// position, yaw turn, and exit portal axis. When `loaded_only` is true, any
    /// unloaded chunk probed by `collision_free_position` returns
    /// [`mod_api::PortalError::ChunksNotLoaded`].
    pub(super) fn arrival_in(
        &self,
        side: &PortalSide<'_>,
        plan: &Plan,
        exit: FoundRectangle,
        loaded_only: bool,
    ) -> std::result::Result<(Vec3, f32, bool), mod_api::PortalError> {
        let b = self.res.behaviours();
        let corner = exit.min_corner;
        let exit_x_axis = b
            .portal_axis(side.world.block(corner.x, corner.y, corner.z))
            .unwrap_or(true);
        let (bottom, rotation) = exit_position(
            exit,
            exit_x_axis,
            plan.entry_x_axis,
            plan.offset,
            plan.width,
            plan.height,
        );
        let mut missing_chunk = false;
        let at = collision_free_position(bottom, plan.width, plan.height, &side.border, |p| {
            if loaded_only && !side.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                missing_chunk = true;
                return None;
            }
            b.collision_shape(side.world.block(p.x, p.y, p.z))
                .map(|s| s.moved(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z))))
        });
        if missing_chunk {
            return Err(mod_api::PortalError::ChunksNotLoaded);
        }
        Ok((at, rotation, exit_x_axis))
    }

    // ---- the player ----

    /// Whether the inventory key opens nothing: vanilla opens the screen,
    /// then `LocalPlayer.handlePortalTransitionEffect` closes it in the same
    /// tick while the player stands in a nether portal, so it is never drawn.
    /// The fading effect after leaving the portal closes nothing.
    pub(super) fn in_portal_transition(&self) -> bool {
        self.portals.client_was_inside
    }

    /// The same on a server's client: `Entity.canUsePortal` (alive, not a
    /// passenger), then only the client's `setAsInsidePortal`, which drives
    /// the confusion effect (`client_portal_effect`). On a server's client
    /// `portals.player` holds only the LocalPlayer's `portalCooldown`.
    pub(super) fn client_inside_nether_portal(&mut self) {
        if !self.player_can_use_portal() {
            return;
        }
        if self.portals.player.cooldown > 0 {
            self.portals.player.cooldown = PLAYER_DELAY;
        } else {
            self.portals.client_inside = true;
        }
    }
    /// Where to wait for the destination of `plan` to load, once its level
    /// is open: the portal its points of interest lead to, or the
    /// approximate exit.
    pub(super) fn arrival_centre(&self, plan: &Plan) -> Vec3 {
        let to_nether = plan.dim == Dim::Nether;
        let portals = self.portal_blocks(plan.approximate, if to_nether { 16 } else { 128 });
        let (min_section, max_section) = if to_nether { (0, 15) } else { (-4, 19) };
        let border = self.border_bounds();
        let found = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &border,
            min_section,
            max_section,
        );
        let centre = found.unwrap_or(plan.approximate);
        Vec3::new(
            f64::from(centre.x) + 0.5,
            f64::from(centre.y),
            f64::from(centre.z) + 0.5,
        )
    }
    /// `LocalPlayer.handlePortalTransitionEffect`: whether the confusion
    /// effect grows this tick. Entering a portal closes the screen only when
    /// it does not allow it (`Screen.isAllowedInPortal`), and plays
    /// `block.portal.trigger` when the effect starts from nothing.
    pub(super) fn client_portal_effect(&mut self) -> bool {
        let inside = std::mem::take(&mut self.portals.client_inside);
        self.portals.client_was_inside = inside;
        if !inside {
            return false;
        }
        // No screen at all (`screen() == null`) is nothing to close.
        if self.screen != Screen::Playing && !self.screen.allowed_in_portal() {
            if matches!(self.screen, Screen::Creative | Screen::Inventory) {
                self.close_container();
                self.carried = None;
            }
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
        if self.screen_fx.portal == 0.0 {
            let pitch = self.world.random.next_float() * 0.4 + 0.8;
            self.audio
                .play("minecraft:block.portal.trigger", None, 0.25, pitch);
        }
        true
    }

    // ---- other entities ----

    /// Positions before the entities move this tick, and `Entity.handlePortal`
    /// at the start of their tick: a mob that stayed in a portal
    /// goes through (transition time 0) and waits for its dimension.
    pub(super) fn handle_entity_portals(&mut self) {
        self.handle_portals(PortalPass::BeforeMove);
    }
    /// `Entity.handlePortal` of the boats, minecarts and ordered entities
    /// that can move before the mobs: it runs before all of them, from
    /// the position they ended the last tick at, as the start of their own
    /// tick does.
    pub(super) fn handle_vehicle_portals(&mut self) {
        self.handle_portals(PortalPass::Opening);
    }
    fn handle_portals(&mut self, pass: PortalPass) {
        let opening = pass == PortalPass::Opening;
        if self.remote.is_some() {
            return;
        }
        self.load_portal_arrivals();
        // Idle fast path (#14221): with no entity carrying portal state and
        // no nether/End portal or End gateway state in any loaded chunk's
        // palette, the walk below can neither tick a cooldown/process
        // down nor leave, `find_portals` already answers "no portal" from
        // the same palette cache, and no start-of-tick snapshot (`before`)
        // is owed to anyone. Gateways count here: `find_end_gateway_portals`
        // traces items, mobs and vehicles from `before`, so a gateway
        // loaded with no nether/End portal (an outer End island) must
        // still snapshot or a fast entity tunnels through in one tick.
        // A tracked entity (inside a portal, or cooling down from one)
        // keeps the full pass; a portal or gateway placed or loaded later
        // changes a chunk, the palette answer flips on the very next
        // call, and entities standing in it are found (from their end
        // position when no snapshot was taken). The snapshot semantics
        // are kept: the opening pass clears last tick's, the others leave
        // `before` as it is.
        if self.portals.level.entities.is_empty() {
            let mut sections = std::mem::take(&mut self.portals.level.sections);
            let may_hold = self.level_may_hold_portal(&mut sections);
            self.portals.level.sections = sections;
            if !may_hold && !self.level_may_hold_travel_portal() {
                if opening {
                    self.portals.before.clear();
                }
                return;
            }
        }
        let mut leaving: Vec<(u32, BlockPos)> = Vec::new();
        // Positions before the entities move, and (only for an entity in a
        // portal, or cooling down from one, which has a state here) whether it
        // can use one: asking every entity on every tick is not worth it. Each
        // pass takes only its own kinds.
        let mut before = std::mem::take(&mut self.portals.before);
        if opening {
            before.clear();
        }
        let mut ids: Vec<(u32, bool, i32)> = Vec::new();
        // Portal handling runs only in entity-ticking chunks; retain frozen
        // states while their entities are outside the simulation distance.
        let entity_ticking = self.entity_ticking_area();
        let frozen = self.mobs_below_off_level();
        let tracked = &self.portals.level.entities;
        // The crystals handle theirs in their own tick (`tick_crystals`).
        let mut present: std::collections::HashSet<u32> =
            self.crystals.iter().map(|crystal| crystal.id).collect();
        for_each_entity!(entity_lists_of!(self), entity => {
            let can_sweep = entity.sweeps_portals();
            let state = tracked.get(&entity.id());
            let has_portal_state = state.is_some();
            if has_portal_state {
                present.insert(entity.id());
            }
            let own_pass = if entity.portal_after_move() {
                PortalPass::AfterMove
            } else if entity.portal_opens_tick() {
                PortalPass::Opening
            } else {
                PortalPass::BeforeMove
            };
            let again = pass == PortalPass::AfterMove
                && entity.portal_again_after_move()
                && state.is_some_and(|state| state.process.is_some_and(|process| process.inside));
            // Entity.processPortalCooldown still runs for entities this
            // portal pass cannot send, such as an ender pearl.
            if (own_pass == pass || again) && (can_sweep || has_portal_state) {
                // It ticks by where that tick began, however far it moved since.
                let moved_from = entity.portal_from().filter(|_| pass == PortalPass::AfterMove);
                let at = moved_from.unwrap_or(entity.position());
                if frozen.contains(&entity.id()) || !entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                    continue;
                }
                if can_sweep && entity.portal_from().is_none() {
                    before.insert(entity.id(), entity.position());
                }
                if has_portal_state {
                    ids.push((
                        entity.id(),
                        can_sweep && entity.can_use_portal(self),
                        self.dimension_changing_delay(entity.id()),
                    ));
                }
            }
        });
        self.portals.before = before;
        self.portals
            .level
            .entities
            .retain(|id, _| present.contains(id));
        // SulfurCube.tickFuse runs before Entity.handlePortal. A cube removed
        // there must neither decrement its cooldown nor travel before its blast.
        // Only consulted per leaving id below: with nothing tracked due,
        // walking every mob for sulfur cubes that blast first would cost
        // the pass this gate exists to avoid.
        let removed_before_portal: std::collections::HashSet<u32> = if ids.is_empty() || opening {
            Default::default()
        } else {
            self.mobs
                .iter()
                .filter(|m| horizon_client::mobs::sulfur_cube::removes_before_portal_tick(m))
                .map(|m| m.id)
                .collect()
        };
        for (id, allowed, delay) in ids {
            if removed_before_portal.contains(&id) {
                continue;
            }
            let Some(state) = self.portals.level.entities.get_mut(&id) else {
                continue;
            };
            if let Some(entry) = state.handle(allowed, 0, delay) {
                leaving.push((id, entry));
            }
            if state.cooldown == 0 && state.process.is_none() {
                self.portals.level.entities.remove(&id);
            }
        }
        for (id, entry) in leaving {
            // `Entity.teleportCrossDimension` carries the passengers: a
            // vehicle server players ride takes them along.
            if self.lan.as_ref().is_some_and(|host| {
                host.hub.guests.iter().any(|guest| {
                    guest
                        .vehicle
                        .is_some_and(|mount| self.vehicle_tree_contains_mount(id, mount))
                })
            }) {
                let cooldown = self
                    .portals
                    .level
                    .entities
                    .get(&id)
                    .map_or(0, |s| s.cooldown);
                self.portals.carried_cooldown.insert(id, cooldown);
                if let Some(c) = self.carts.iter().find(|c| c.id == id) {
                    self.portals.carried_motion.insert(id, c.velocity);
                    self.portals.carried_at.insert(id, c.position);
                } else if let Some(b) = self.boats.iter().find(|b| b.id == id) {
                    self.portals.carried_at.insert(id, b.position);
                } else if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
                    self.portals.carried_at.insert(id, m.position);
                }
                self.portals.carrying.push((self.dim, id, entry));
            } else {
                self.send_through_portal(id, entry);
            }
        }
    }
    /// `Entity.load`: the saved `PortalCooldown` (an entity that just came
    /// through stands in its exit portal until its own cooldown expires).
    /// It sets the counter and leaves a portal process the entity already
    /// has, and a zero counter is a counter like any other.
    pub(super) fn restore_portal_cooldown(&mut self, id: u32, tag: &Tag) {
        let cooldown = tag
            .get("PortalCooldown")
            .and_then(horizon_client::nbt_path::int_value)
            .unwrap_or(0);
        if let Some(traveller) = self.end.travel.travellers.get_mut(&id) {
            traveller.set_cooldown(cooldown);
        }
        if cooldown != 0 || self.portals.level.entities.contains_key(&id) {
            let state = self.portals.level.entities.entry(id).or_default();
            state.cooldown = cooldown;
            if cooldown == 0 && state.process.is_none() {
                self.portals.level.entities.remove(&id);
            }
        }
    }
    /// `Entity.load` on a live entity (`/data merge`): `getIntOr("PortalCooldown", 0)`
    /// takes any numeric tag and leaves the portal process as it is.
    pub(super) fn reload_portal_cooldown(&mut self, id: u32, tag: &Tag) {
        if let Some(portal) = self.portals.level.entities.get_mut(&id) {
            portal.cooldown = tag
                .get("PortalCooldown")
                .and_then(horizon_client::nbt_path::int_value)
                .unwrap_or(0);
        } else {
            self.restore_portal_cooldown(id, tag);
        }
    }
    /// `Entity.saveWithoutId` writes the live `PortalCooldown`: the countdown
    /// `Entity.processPortalCooldown` ticks down, not the value the entity was
    /// loaded with. Every entity that can stand in a portal takes it from the
    /// portal state, as the projectile writer does. An entity the portal
    /// state does not know is not on a cooldown, and writes 0.
    pub(super) fn save_portal_cooldown(&self, id: u32, tag: &mut Tag) {
        // An entity inside an End gateway counts down on the gateway's state.
        let cooldown = self.end.travel.travellers.get(&id).map_or_else(
            || horizon_client::nether_portal::portal_cooldown(&self.portals.level.entities, id),
            |traveller| traveller.cooldown(),
        );
        horizon_client::nether_portal::put_portal_cooldown(tag, cooldown);
    }
    /// `Entity.saveWithoutId`: the modeled projectile codecs share the live cooldown
    /// between command reads and chunk writes. Kept under its name and signature for
    /// the mod points; the body is `save_portal_cooldown`, which arrows use too.
    pub(super) fn save_projectile_portal_cooldown(
        &self,
        projectile: &horizon_client::projectiles::Projectile,
        tag: &mut Tag,
    ) {
        self.save_portal_cooldown(projectile.id, tag);
    }
    /// `Entity.getDimensionChangingDelay`, by class: boats and minecarts
    /// (`VehicleEntity`) always 10, projectiles (`Projectile`) 2; any other
    /// entity takes its first passenger's delay when that is a server player
    /// (`Player.getDimensionChangingDelay`), else 300.
    pub(super) fn dimension_changing_delay(&self, id: u32) -> i32 {
        if self.boats.iter().any(|b| b.id == id)
            || self.carts.iter().any(|c| c.id == id)
            || self.lan_acting_entity == Some(id)
            || self
                .lan
                .iter()
                .flat_map(|h| &h.hub.guests)
                .any(|g| g.entity_id as u32 == id)
        {
            VEHICLE_DELAY
        } else if self.creatures.projectiles.iter().any(|p| p.id == id)
            || self.tridents.iter().any(|t| t.id == id)
            || self.rockets.iter().any(|r| r.id == id)
        {
            PROJECTILE_DELAY
        } else if self
            .seated_passengers(id)
            .first()
            .is_some_and(|&(_, _, player)| player)
        {
            PLAYER_DELAY
        } else {
            ENTITY_DELAY
        }
    }
    /// `Entity.setAsInsidePortal` on an entity that is still on its portal
    /// cooldown, whatever the portal: the cooldown restarts and it stays.
    pub(super) fn restart_portal_cooldown(&mut self, id: u32) -> bool {
        if self
            .portals
            .level
            .entities
            .get(&id)
            .is_some_and(|state| state.cooldown > 0)
        {
            self.set_portal_cooldown(id);
            true
        } else {
            false
        }
    }
    /// `Entity.setPortalCooldown`: assign the passenger-dependent delay,
    /// leaving the existing portal process intact.
    pub(super) fn set_portal_cooldown(&mut self, id: u32) {
        let delay = self.dimension_changing_delay(id);
        self.portals.level.entities.entry(id).or_default().cooldown = delay;
    }
    /// `LivingEntity.canUsePortal` over a player's body and its transport
    /// (arismoko/horizon#943): `Entity.canUsePortal(false)` (alive, nobody's passenger) and
    /// not asleep (`isSleeping`). The one rule the client's portal entry,
    /// the player in place and the guest arm of the `LivingRef` read answer
    /// — a parity fix: the client's own entry used to skip the sleep half
    /// (vanilla `LivingEntity.canUsePortal` checks it).
    pub(super) fn can_use_portal_of(
        &self,
        p: &horizon_client::motion::PlayerMotion,
        riding: bool,
        sleeping: bool,
    ) -> bool {
        !p.health.dead_or_dying() && !riding && !sleeping
    }
    /// [`can_use_portal_of`](Self::can_use_portal_of) for the player of
    /// this game.
    pub(super) fn player_can_use_portal(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| self.can_use_portal_of(p, self.riding.is_some(), p.sleeping))
    }
    /// The rest of `NetherPortalBlock.randomTick` after a won roll: with a
    /// player close enough for spawning, a zombified piglin spawns on the block
    /// under the portal column when it is a valid spawn, plays its ambient
    /// sound (`EntityType.spawn`) and waits out a portal cooldown, with the
    /// vehicle it spawned riding, if any.
    pub(super) fn portal_spawn(&mut self, pos: [i32; 3]) {
        // ChunkMap.anyPlayerCloseEnoughForSpawning: a non-spectator within 128
        // blocks of the chunk centre.
        let centre = [
            f64::from((pos[0] >> 4) * 16 + 8),
            f64::from((pos[2] >> 4) * 16 + 8),
        ];
        let close = self.level_players().iter().any(|p| {
            let (dx, dz) = (p.position.x - centre[0], p.position.z - centre[1]);
            !p.spectator && dx * dx + dz * dz < 16384.0
        });
        if !close {
            return;
        }
        let facts = self.res.facts();
        let mut y = pos[1];
        while &*facts.get(self.world.block(pos[0], y, pos[2])).name == "minecraft:nether_portal" {
            y -= 1;
        }
        // `BlockState.isValidSpawn(level, pos, ZOMBIFIED_PIGLIN)`: the same
        // per-state table the natural spawns read, so glowstone's 15 light and
        // bedrock's `isValidSpawn(never)` both refuse it.
        let w = self.mob_world_base(&[]);
        if !spawn_rules::is_valid_spawn(Species::ZombifiedPiglin, &w, pos[0], y, pos[2]) {
            return;
        }
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(y + 1),
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(id) = self.spawn_mob(
            "minecraft:zombified_piglin",
            at,
            false,
            super::creatures::SpawnSite::Finalizing(
                horizon_client::mobs::spawn_rules::Reason::Structure,
            ),
        ) {
            // `EntityType.spawn` calls `Mob.playAmbientSound` once the mob is in
            // the level, before the cooldown below.
            let _ = self.mob_ambient(id);
            // setPortalCooldown: the new piglin does not travel at once.
            self.set_portal_cooldown(id);
            // ...nor does the vehicle `Zombie.finalizeSpawn` seated a baby on
            // (a chicken jockey): `entity.getVehicle().setPortalCooldown()`.
            if let Some(vehicle) = self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.extra.mount)
            {
                self.set_portal_cooldown(vehicle);
            }
        }
    }
    /// `canUsePortal(false)` of a mob: what the mob itself decides
    /// (`mobs::mob_can_use_portal`), riding nothing, not asleep, and not
    /// carrying the players this side does.
    pub(super) fn mob_portal_eligible(&self, m: &horizon_client::mobs::Mob) -> bool {
        horizon_client::mobs::mob_can_use_portal(m)
            && m.extra.mount.is_none()
            && self.riding != Some(m.id)
            && (!self.guest_rides(m.id) || self.carries_riders())
    }
    /// `Entity.canUsePortal(false)` for a primed TNT: it carries no mob.
    pub(super) fn tnt_can_use_portal(&self, id: u32) -> bool {
        // Id 0: not tracked yet, nothing to key its portal state by.
        id != 0 && !self.mobs.iter().any(|m| m.extra.mount == Some(id))
    }
    /// `canUsePortal(false)` of a boat or minecart: it is nobody's passenger;
    /// the mobs riding it, and on a server the players, cross with it.
    pub(super) fn vehicle_can_use_portal(&self, id: u32) -> bool {
        // The window's player is moved by its own trip, not by the vehicle's.
        if self.riding == Some(id) {
            return false;
        }
        // Mob riders always go along; server players only on a server.
        !self.ridden_by_guest(id) || self.carries_riders()
    }
    /// Whether a vehicle can take the server players riding it through a
    /// portal: only a server moves players between its levels. Elsewhere a
    /// ridden vehicle stays, rather than leave its rider behind.
    fn carries_riders(&self) -> bool {
        // A region's game holds one level: its ridden vehicle leaves as an arrival and its riders by their
        // hand-off (`carry_riders_through_portals`).
        self.options.dedicated.is_some()
    }
    /// The vehicles that went through a portal in `dim` with server players
    /// on them.
    pub(super) fn take_carrying(&mut self, dim: Dim) -> Vec<(u32, BlockPos)> {
        let (here, other) = std::mem::take(&mut self.portals.carrying)
            .into_iter()
            .partition(|(d, ..)| *d == dim);
        self.portals.carrying = other;
        here.into_iter().map(|(_, id, entry)| (id, entry)).collect()
    }
    /// The plan of vehicle `id` through the portal at `entry`: from its own
    /// position and size (`getPortalDestination(level, vehicle)`). A boat or
    /// minecart, like a mob, lands in the middle of the exit portal's depth
    /// (`AbstractBoat` and `AbstractMinecart.getRelativePortalPosition`).
    pub(super) fn vehicle_plan(&self, id: u32, entry: BlockPos) -> Option<Plan> {
        let at = |own: Vec3| self.portals.carried_at.get(&id).copied().unwrap_or(own);
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some(self.entity_plan(entry, at(m.position), m.width(), m.height(), true));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            let (width, height) = (super::boats::WIDTH as f32, super::boats::HEIGHT as f32);
            return Some(self.entity_plan(entry, at(b.position), width, height, true));
        }
        let c = self.carts.iter().find(|c| c.id == id)?;
        let (width, height) = (
            super::minecarts::WIDTH as f32,
            super::minecarts::HEIGHT as f32,
        );
        Some(self.entity_plan(entry, at(c.position), width, height, true))
    }
    /// `NetherPortalBlock.entityInside` and `EndPortalBlock.entityInside`
    /// for the items, mobs, empty boats and minecarts, and arrows that moved
    /// this tick: the portal blocks their box swept through (an End portal's
    /// transition time is 0 too).
    pub(super) fn find_entity_portals(&mut self) {
        self.find_portals(None);
        // AbstractArrow, ThrowableProjectile and AbstractHurtingProjectile apply
        // block effects before calling Entity.tick, so their refreshed cooldown
        // is decremented (or their new portal handled) in this same tick.
        self.handle_portals(PortalPass::AfterMove);
        self.portals.met.clear();
    }
    /// The portal through which `Entity.handlePortal`, right after projectile
    /// `entity` flew from `from` to `to`, takes it out of the level, and the way
    /// there: what it hit comes to nothing, unless a mod keeps it here
    /// (`may_leave_by`). `pearl_owner` is an ender pearl's.
    pub(super) fn portal_in_flight(
        &self,
        entity: &impl super::entity::Entity,
        from: Vec3,
        to: Vec3,
        pearl_owner: Option<[i32; 4]>,
        sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> Option<(BlockPos, Plan)> {
        use horizon_client::nether_portal::portal_cooldown;
        let (width, height) = entity.portal_size().filter(|_| entity.portal_sweeps())?;
        if portal_cooldown(&self.portals.level.entities, entity.id()) > 0 {
            return None;
        }
        let entry = self.swept_portal_box(from, to, entity.portal_bounds(to)?, sections)?;
        let plan = self.entity_plan(entry, to, width, height, false);
        (self.may_enter(plan.dim) && self.pearl_owner_may_leave_the_end(pearl_owner, &plan))
            .then_some((entry, plan))
    }
    /// Whether the mods let projectile `id` go through the portal it met in its
    /// flight ([`Self::portal_in_flight`]). They are asked here only.
    pub(super) fn may_leave_by(&mut self, id: u32, (entry, plan): (BlockPos, Plan)) -> bool {
        let may = self.may_travel_through(id, &plan);
        self.portals.met.insert(id, (entry, may.then_some(plan)));
        may
    }
    /// `EndCrystal.tick`'s `handlePortal`, after the blocks' effects: the
    /// portal block that crystal `i` goes through now.
    pub(super) fn crystal_portal(&mut self, i: usize) -> Option<BlockPos> {
        if self.remote.is_some() {
            return None;
        }
        let (id, at) = (self.crystals[i].id, self.crystals[i].position);
        let bounds = self.crystals[i].bounds();
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let entry = self.swept_portal_box(at, at, bounds, &mut sections);
        self.portals.level.sections = sections;
        if entry.is_none() && !self.portals.level.entities.contains_key(&id) {
            return None;
        }
        let delay = self.dimension_changing_delay(id);
        let state = self.portals.level.entities.entry(id).or_default();
        if let Some(entry) = entry {
            state.set_inside(entry, delay);
        }
        let through = state.handle(true, 0, delay);
        if state.cooldown == 0 && state.process.is_none() {
            self.portals.level.entities.remove(&id);
        }
        through
    }
    /// The same for the vehicles server players ride, once `tick_guests` has
    /// moved them: a ridden vehicle moves with its rider, after the other
    /// entities were swept, so without this pass its portal is found a tick
    /// late, from where it has already moved on to.
    pub(super) fn find_ridden_vehicle_portals(&mut self, ridden: &[u32]) {
        if !ridden.is_empty() {
            self.find_portals(Some(ridden));
        }
    }
    /// `Entity.checkInsideBlocks` for a boat driven by `handleMoveVehicle`:
    /// the server resolves its move and then snaps an accepted packet to its
    /// target. Both segments can cross the thin portal between tick snapshots.
    pub(super) fn record_boat_end_portal_contact(
        &mut self,
        id: u32,
        from: Vec3,
        reached: Vec3,
        to: Vec3,
        bounds: Aabb,
    ) {
        if (from == reached && reached == to) || self.portals.boat_end_contacts.contains_key(&id) {
            return;
        }
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let entry = self
            .swept_portal_box(
                from,
                reached,
                bounds.move_by(reached.subtract(to)),
                &mut sections,
            )
            .or_else(|| {
                if reached != to {
                    self.swept_portal_box(reached, to, bounds, &mut sections)
                } else {
                    None
                }
            });
        self.portals.level.sections = sections;
        if let Some(pos) = entry
            && self.is_end_portal(self.world.block(pos.x, pos.y, pos.z))
        {
            self.portals.boat_end_contacts.insert(id, (self.dim, pos));
        }
    }

    fn find_portals(&mut self, only: Option<&[u32]>) {
        if self.remote.is_some() {
            return;
        }
        let ridden = if only.is_none() {
            self.guest_vehicles()
        } else {
            Vec::new()
        };
        // A trident or rocket in flight gets its id here, before the walk.
        if only.is_none() {
            for index in 0..self.tridents.len() {
                let t = &self.tridents[index];
                if !t.in_ground || t.previous != t.position {
                    super::entity_residency::assign_resident_id!(
                        self.tridents,
                        index,
                        t,
                        &mut self.next_entity,
                        None
                    );
                }
            }
            for index in 0..self.rockets.len() {
                let r = &self.rockets[index];
                if r.attached_to.is_none() && !r.attached {
                    super::entity_residency::assign_resident_id!(
                        self.rockets,
                        index,
                        r,
                        &mut self.next_entity,
                        None
                    );
                }
            }
        }
        let mut inside: Vec<(u32, BlockPos, i32)> = Vec::new();
        let mut portal_sections = std::mem::take(&mut self.portals.level.sections);
        let dim = self.dim;
        let keep_other_contacts = |id: &u32, contact: &mut (Dim, BlockPos)| {
            contact.0 != dim || (only.is_none() && ridden.contains(id))
        };
        // No loaded section has a portal state in its palette (nearly always): no
        // sweep below can meet a portal block, so the walk would find nothing.
        if self.portals.met.is_empty() && !self.level_may_hold_portal(&mut portal_sections) {
            self.portals.boat_end_contacts.retain(keep_other_contacts);
            self.portals.level.sections = portal_sections;
            return;
        }
        // Only the entities that ticked (which began in entity-ticking chunks)
        // moved, so only they can have swept into a portal.
        let entity_ticking = self.entity_ticking_area();
        let frozen = self.mobs_below_off_level();
        // The first portal block each entity's box swept through since the
        // start of its tick (a stuck arrow that did not move enters none).
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.sweeps_portals() {
                continue;
            }
            let (id, to) = (entity.id(), entity.position());
            if let Some(&(entry, _)) = self.portals.met.get(&id) {
                inside.push((id, entry, self.dimension_changing_delay(id)));
                continue;
            }
            let began = entity
                .portal_from()
                .unwrap_or_else(|| self.portals.before.get(&id).copied().unwrap_or(to));
            if frozen.contains(&id)
                || !entity_ticking(began.x.floor() as i32, began.z.floor() as i32)
            {
                continue;
            }
            if !entity.portal_sweeps() || !entity.can_use_portal(self) {
                continue;
            }
            let swept_later = match only {
                Some(ids) => !ids.contains(&id),
                None => ridden.contains(&id),
            };
            if swept_later {
                continue;
            }
            let from = if entity.portal_on_the_way(self) {
                began
            } else {
                to
            };
            let Some(bounds) = entity.portal_bounds(to) else {
                continue;
            };
            let entry = self
                .swept_portal_box(from, to, bounds, &mut portal_sections)
                .or_else(|| {
                    let &(contact_dim, pos) = self.portals.boat_end_contacts.get(&id)?;
                    (contact_dim == dim && self.is_end_portal(self.world.block(pos.x, pos.y, pos.z)))
                        .then_some(pos)
                });
            if let Some(pos) = entry {
                inside.push((id, pos, self.dimension_changing_delay(id)));
            }
        });
        self.portals.level.sections = portal_sections;
        self.portals.boat_end_contacts.retain(keep_other_contacts);
        for (id, pos, delay) in inside {
            self.portals
                .level
                .entities
                .entry(id)
                .or_default()
                .set_inside(pos, delay);
        }
    }
    /// Original mod-facing signature: a width-by-height box. The game's
    /// AABB path calls `swept_portal_box`; this wrapper keeps mods working.
    #[allow(dead_code)] // mod-facing signature; the game path uses _box
    fn swept_portal(
        &self,
        from: Vec3,
        to: Vec3,
        width: f32,
        height: f32,
        portal_sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> Option<BlockPos> {
        let half = f64::from(width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(to.x - half, to.y, to.z - half),
            Vec3::new(to.x + half, to.y + f64::from(height), to.z + half),
        );
        self.swept_portal_box(from, to, bounds, portal_sections)
    }

    /// The first nether or End portal block an entity box swept through
    /// (`Entity.checkInsideBlocks`, whose first portal sets the entry).
    fn swept_portal_box(
        &self,
        from: Vec3,
        to: Vec3,
        bounds: Aabb,
        portal_sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> Option<BlockPos> {
        let bounds = bounds.deflate(Vec3::new(
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
        ));
        // Every block the sweep visits lies in the box covering both ends.
        let start = bounds.move_by(from.subtract(to));
        let reach = bounds.union_bounds(start).inflate(Vec3::new(1.0, 1.0, 1.0));
        if !self.may_hold_portal(reach, portal_sections) {
            return None;
        }
        let mut found = None;
        let _ = horizon_core::geometry::sweep_intersected_blocks(
            from,
            to,
            bounds,
            1_000_000,
            |p, _| {
                let state = self.world.block(p.x, p.y, p.z);
                if self.res.behaviours().portal_axis(state).is_some()
                    || (self.is_end_portal(state) && touches_end_portal_box(from, to, start, p))
                {
                    found = Some(p);
                    return false;
                }
                true
            },
        );
        found
    }
    /// Whether a section `reach` touches has a nether or End portal state in
    /// its palette: without one, no block there is a portal. Palette answers are
    /// kept per chunk across ticks (`portal_sections`); a box over many
    /// sections is not checked.
    fn may_hold_portal(
        &self,
        reach: horizon_core::geometry::Aabb,
        sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> bool {
        use horizon_client::section_mask::SectionMask;
        let (min, max) = (reach.min_position(), reach.max_position());
        if !min.is_finite() || !max.is_finite() {
            return true;
        }
        let (min, max) = (BlockPos::containing(min), BlockPos::containing(max));
        let top = self.world.layout().sections() as i32 - 1;
        let (x0, x1) = (min.x >> 4, max.x >> 4);
        let (z0, z1) = (min.z >> 4, max.z >> 4);
        let (y0, y1) = (
            ((min.y - self.world.bottom_y()) >> 4).clamp(0, top),
            ((max.y - self.world.bottom_y()) >> 4).clamp(0, top),
        );
        let count = (i64::from(x1) - i64::from(x0) + 1)
            * (i64::from(y1) - i64::from(y0) + 1)
            * (i64::from(z1) - i64::from(z0) + 1);
        if count > 64 {
            return true;
        }
        let y_mask = SectionMask::below(y1 as usize + 1).from(y0 as usize);
        let chunks = &self.world.chunks;
        (x0..=x1).any(|cx| {
            (z0..=z1).any(|cz| {
                chunks.get(&(cx, cz)).is_some_and(|chunk| {
                    let portals = sections.get((cx, cz), chunk, |v| self.is_portal_state(v));
                    !(portals & y_mask).is_empty()
                })
            })
        })
    }
    /// [`Self::may_hold_portal`] for the whole level: whether any loaded section has
    /// a nether or End portal state in its palette.
    pub(super) fn level_may_hold_portal(
        &self,
        sections: &mut horizon_client::portal_sections::PortalSections,
    ) -> bool {
        sections.any(&self.world.chunks, |v| self.is_portal_state(v))
    }
    /// A nether or End portal state, by its id in a palette.
    fn is_portal_state(&self, v: u32) -> bool {
        let state = horizon_world::registry::BlockStateId(v);
        self.res.behaviours().portal_axis(state).is_some() || self.is_end_portal(state)
    }
    /// `Entity.teleportCrossDimension` away from the loaded dimension: the
    /// entity is saved and removed, and waits for its dimension to load.
    fn remove_portal_vehicle_tree(&mut self, root: u32) {
        let tree = self.passenger_tree(root);
        // The tree leaves this level as `Entity.changeDimension` does, its
        // riders with it.
        for id in &tree {
            self.note_leave(*id, mod_api::LeaveReason::ChangedDimension, None);
        }
        self.mobs.retain(|m| !tree.contains(&m.id));
        self.persist.off_level.retain(|id, _| !tree.contains(id));
        self.boats.retain(|b| !tree.contains(&b.id));
        self.carts.retain(|c| !tree.contains(&c.id));
        self.take_passenger_entities(&tree, true);
    }
    /// Where an entity that changes level alone stands, and the width and
    /// height of its box: an item, a primed TNT, a trident, a firework, an
    /// experience orb, an End crystal, or an arrow or other projectile a chunk
    /// saves (`is_portal_projectile`). None for every other entity: a mob, a
    /// boat or a minecart crosses as a vehicle tree with its riders.
    pub(super) fn lone_traveller_box(&self, id: u32) -> Option<(Vec3, f32, f32)> {
        if let Some(e) = self.dropped.iter().find(|e| e.id == id) {
            let [width, height, _] = e.dims();
            return Some((e.position, width, height));
        }
        if let Some(t) = self.tnts.iter().find(|t| t.id == id) {
            let [width, height, _] = t.dims();
            return Some((t.position, width, height));
        }
        if let Some(t) = self.tridents.iter().find(|t| t.id == id) {
            let [width, height, _] = t.dims();
            return Some((t.position, width, height));
        }
        if let Some(r) = self.rockets.iter().find(|r| r.id == id) {
            let [width, height, _] = r.dims();
            return Some((r.position, width, height));
        }
        if let Some(o) = self.orbs.iter().find(|o| o.id == id) {
            let [width, height, _] = o.dims();
            return Some((o.position, width, height));
        }
        if let Some(c) = self.crystals.iter().find(|c| c.id == id) {
            let size = c.bounds().size();
            return Some((c.position, size.x as f32, size.y as f32));
        }
        let entity = self.entity(id)?;
        let target = self.native_entity_target(entity)?;
        if matches!(
            target,
            super::commands::Target::Stand(_)
                | super::commands::Target::Frame(_)
                | super::commands::Target::Painting(_)
                | super::commands::Target::Falling(_)
                | super::commands::Target::Cushion(_)
                | super::commands::Target::Other(_)
                | super::commands::Target::Fangs(_)
                | super::commands::Target::Dragon(_)
                | super::commands::Target::Spawner(_)
                | super::commands::Target::Cloud(_)
        ) {
            let at = self.target_position(target)?;
            let [width, height] = self.entity_dimensions(entity)?;
            return Some((Vec3::new(at[0], at[1], at[2]), width as f32, height as f32));
        }
        let p = self
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == id && (is_arrow(p) || is_portal_projectile(p)))?;
        let (width, height) = projectile_box(p);
        Some((p.position, width, height))
    }
    /// `Entity.teleportCrossDimension` for an entity that changes level alone
    /// (`lone_traveller_box`): its saved compound, with its attachments, and
    /// the live state its copy takes over (`restoreFrom`), as it leaves the
    /// level in place (`removeAfterChangingDimensions`). None, with the entity
    /// left where it is, for any other entity or a projectile with no saved
    /// form.
    pub(super) fn take_lone_traveller(
        &mut self,
        id: u32,
    ) -> Option<(Tag, super::entity_initialization::TransferredEntityState)> {
        use super::commands::Target;
        let entity = self.entity(id)?;
        let target = self.native_entity_target(entity)?;
        if matches!(
            target,
            Target::Stand(_)
                | Target::Frame(_)
                | Target::Painting(_)
                | Target::Falling(_)
                | Target::Cushion(_)
                | Target::Other(_)
                | Target::Fangs(_)
                | Target::Crystal(_)
                | Target::Dragon(_)
                | Target::Spawner(_)
                | Target::Cloud(_)
        ) {
            let mut tag = self.command_target_nbt(target)?;
            super::persist::write_attachments(&mut tag, id, &self.entity_attachments);
            let state = self.take_transferred_entity_state(id);
            // Remove only the resident body: no death, drops, or discard effects.
            // It leaves the level as `Entity.changeDimension` does.
            self.note_leave(id, mod_api::LeaveReason::ChangedDimension, None);
            match target {
                Target::Stand(_) => self.armor_stands.retain(|e| e.id != id),
                Target::Frame(_) => self.item_frames.retain(|e| e.id != id),
                Target::Painting(_) => self.paintings.retain(|e| e.id != id),
                Target::Falling(_) => self.falling.retain(|e| e.id != id),
                Target::Cushion(_) => self.cushions.retain(|e| e.id != id),
                Target::Other(_) => self.others.retain(|e| e.id != id),
                Target::Fangs(_) => self.fangs.list.retain(|e| e.id != id),
                Target::Crystal(_) => self.crystals.retain(|e| e.id != id),
                Target::Dragon(id) => {
                    self.remove_resident_dragon(id);
                }
                Target::Spawner(_) => self.ominous_spawners.retain(|e| e.id != id),
                Target::Cloud(_) => self.breath_clouds.retain(|e| e.id != id),
                _ => unreachable!("lone traveller kind selected above"),
            }
            self.forget_entity(id);
            return Some((tag, state));
        }
        enum List {
            Item,
            Tnt,
            Trident,
            Rocket,
            Orb,
            Projectile,
        }
        let (mut tag, list, i) = if let Some(i) = self.dropped.iter().position(|e| e.id == id) {
            let uuid = self.uuid_for(id);
            let tag = horizon_client::entity_nbt::item_entity_to_nbt_with_items(
                &self.dropped[i],
                uuid,
                self.persist_raw(id),
                self.items(),
            );
            (tag, List::Item, i)
        } else if let Some(i) = self.tnts.iter().position(|t| t.id == id) {
            (self.tnt_nbt(i), List::Tnt, i)
        } else if let Some(i) = self.tridents.iter().position(|t| t.id == id) {
            let uuid = self.uuid_for(id);
            let tag =
                self.tridents[i].to_nbt(uuid, &self.pack.assets.registry, self.persist_raw(id));
            (tag, List::Trident, i)
        } else if let Some(i) = self.rockets.iter().position(|r| r.id == id) {
            let uuid = self.uuid_for(id);
            let tag = self.rockets[i].to_nbt(uuid, self.level.player_uuid, self.persist_raw(id));
            (tag, List::Rocket, i)
        } else if let Some(i) = self.orbs.iter().position(|o| o.id == id) {
            let uuid = self.uuid_for(id);
            let tag = horizon_client::entity_nbt::orb_to_nbt(&self.orbs[i], uuid);
            let tag = super::persist::with_raw(tag, self.persist_raw(id));
            (tag, List::Orb, i)
        } else {
            let i = self
                .creatures
                .projectiles
                .iter()
                .position(|p| p.id == id && (is_arrow(p) || is_portal_projectile(p)))?;
            let (uuid, owner) = (self.uuid_for(id), self.projectile_owner_uuid(i));
            let p = &self.creatures.projectiles[i];
            let target = match p.kind {
                horizon_client::projectiles::ProjectileKind::ShulkerBullet { target, .. } => target,
                _ => None,
            };
            let target = target.and_then(|who| self.save_who_uuid(who));
            let in_block = p
                .arrow
                .as_ref()
                .and_then(|a| a.last_state)
                .map(|s| self.state_to_nbt(s));
            let raw = self.persist_raw(id);
            use horizon_client::entity_nbt::{
                arrow_to_nbt, fireball_to_nbt, spit_or_bullet_to_nbt, throwable_to_nbt,
            };
            let tag = arrow_to_nbt(p, uuid, owner, in_block, raw)
                .or_else(|| fireball_to_nbt(p, uuid, owner, raw))
                .or_else(|| throwable_to_nbt(p, uuid, owner, raw))
                .or_else(|| spit_or_bullet_to_nbt(p, uuid, owner, target, raw))?;
            (tag, List::Projectile, i)
        };
        super::persist::write_attachments(&mut tag, id, &self.entity_attachments);
        let state = self.take_transferred_entity_state(id);
        self.note_leave(id, mod_api::LeaveReason::ChangedDimension, None);
        match list {
            List::Item => {
                self.remove_dropped_for(i, mod_api::LeaveReason::ChangedDimension);
                self.detach_entity(id);
            }
            List::Tnt => {
                self.tnts.remove(i);
                self.forget_entity(id);
            }
            List::Trident => {
                self.tridents.remove(i);
                self.forget_entity(id);
            }
            List::Rocket => {
                self.rockets.remove(i);
                self.forget_entity(id);
            }
            List::Orb => {
                self.orbs.remove(i);
                self.forget_entity(id);
            }
            List::Projectile => {
                self.creatures.projectiles.remove(i);
                self.forget_entity(id);
            }
        }
        Some((tag, state))
    }

    pub(super) fn send_through_portal(&mut self, id: u32, entry: BlockPos) {
        let arrivals = self.portals.arrivals.len();
        // The entities that leave with it, whose spectators follow them
        // (`Entity.teleportSpectators` for each passenger and the vehicle):
        // taken once the tree may travel, so a passenger a hook kept back stays
        // with its spectators.
        let mut travellers = Vec::new();
        // `Entity.handlePortal`: setPortalCooldown before the teleport, which
        // restoreFrom copies to the arriving entity.
        let cooldown = self.dimension_changing_delay(id);
        if let Some((at, width, height)) = self.lone_traveller_box(id) {
            let plan = if let Some((_, settled)) = self.portals.met.remove(&id) {
                settled
            } else {
                let living = self.armor_stands.iter().any(|stand| stand.id == id);
                let plan = self.entity_plan(entry, at, width, height, living);
                (self.pearl_may_leave_the_end(id, &plan) && self.may_travel_through(id, &plan))
                    .then_some(plan)
            };
            let Some(plan) = plan else {
                return;
            };
            travellers = self.portal_travellers(id);
            let tnt_used_portal = self.tnts.iter().any(|t| t.id == id);
            let Some((tag, state)) = self.take_lone_traveller(id) else {
                return;
            };
            let state = TransferredArrivalState::Entity(state);
            self.queue_arrival(plan, tag, Some(state), Some(cooldown), tnt_used_portal);
        } else if let Some(i) = self.mobs.iter().position(|m| m.id == id) {
            let m = &self.mobs[i];
            let plan = self.entity_plan(entry, m.position, m.width(), m.height(), true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            travellers = self.portal_travellers(id);
            self.queue_vehicle_arrival(id, plan, cooldown);
        } else if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            let b = &self.boats[i];
            let (width, height) = (super::boats::WIDTH as f32, super::boats::HEIGHT as f32);
            let plan = self.entity_plan(entry, b.position, width, height, true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            travellers = self.portal_travellers(id);
            self.queue_vehicle_arrival(id, plan, cooldown);
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            let c = &self.carts[i];
            let (width, height) = (
                super::minecarts::WIDTH as f32,
                super::minecarts::HEIGHT as f32,
            );
            let plan = self.entity_plan(entry, c.position, width, height, true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            travellers = self.portal_travellers(id);
            self.queue_vehicle_arrival(id, plan, cooldown);
        }
        self.finish_portal_departure(arrivals, id, entry, &travellers);
    }

    /// A vehicle (a mob, a boat or a minecart) with its passengers, taken out of the level as one more waiting
    /// arrival that lands through `plan`'s portal, with the portal cooldown `cooldown`. False when it could not be
    /// taken.
    fn queue_vehicle_arrival(&mut self, id: u32, plan: Plan, cooldown: i32) -> bool {
        let is_mob = self.mobs.iter().any(|m| m.id == id);
        let is_cart = self.carts.iter().any(|c| c.id == id);
        if !is_mob && !is_cart && !self.boats.iter().any(|b| b.id == id) {
            return false;
        }
        if !is_mob {
            self.release_vehicle_container(id);
        }
        let Some((mut tag, state)) = self.take_vehicle_tree_transfer(id) else {
            return false;
        };
        if is_mob {
            // Entity.removeAfterChangingDimensions drops the leash.
            if let Tag::Compound(c) = &mut tag {
                c.remove(&"leash".into());
            }
        } else if is_cart {
            // `PositionMoveRotation.of(this)` takes the cart's `getKnownMovement`.
            let m = super::vehicle_teleport::cart_known_movement(
                horizon_client::entity_nbt::motion(&tag),
            );
            if let Tag::Compound(c) = &mut tag {
                c.insert("Motion".into(), doubles([m.x, m.y, m.z]));
            }
        }
        self.remove_portal_vehicle_tree(id);
        let state = TransferredArrivalState::VehicleTree(state);
        self.queue_arrival(plan, tag, Some(state), Some(cooldown), false);
        true
    }

    /// The entity `tag`, taken out of the level in place, waits to land through `plan`'s portal. It is in the
    /// server's list of arrivals from here on, as the file keeps it, so its `tag` is complete: `cooldown` is the
    /// portal cooldown the arriving entity restores, where `tag` does not have it.
    fn queue_arrival(
        &mut self,
        plan: Plan,
        mut tag: Tag,
        transferred: Option<TransferredArrivalState>,
        cooldown: Option<i32>,
        tnt_used_portal: bool,
    ) {
        if let (Some(cooldown), Tag::Compound(c)) = (cooldown, &mut tag) {
            c.insert("PortalCooldown".into(), Tag::Int(cooldown));
        }
        let mut arrival = Arrival {
            tnt_used_portal,
            retry_ticks: 0,
            plan,
            tag,
            transferred,
            ticket: Default::default(),
        };
        let saved = (!arrival_unsaved(&arrival)).then(|| departure_tag(&arrival, self.dim));
        arrival.ticket = self.regions.tasks.arrivals.leave(
            self.queue_id(),
            saved,
            self.regions.abandoned.as_deref(),
        );
        self.portals.arrivals.push(arrival);
    }

    /// Claims the arrival with this ticket, to land it here. False when another game has it now.
    fn claim_arrival(&self, ticket: super::region_arrivals::Ticket) -> bool {
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.tasks.arrivals.claim(ticket, abandoned)
    }

    /// The claimed arrival with this ticket is in the level.
    pub(super) fn arrival_landed(&self, ticket: super::region_arrivals::Ticket) {
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.tasks.arrivals.landed(ticket, abandoned);
    }

    fn discard_arrival(&self, ticket: super::region_arrivals::Ticket) {
        let abandoned = self.regions.abandoned.as_deref();
        self.regions.tasks.arrivals.discard(ticket, abandoned);
    }

    /// The arrivals among the loaded entities, taken with them: they have landed once those are in the level.
    pub(super) fn take_joining_arrivals(&mut self) -> Vec<super::region_arrivals::Ticket> {
        std::mem::take(&mut self.portals.joining)
    }

    /// The end of `Entity.handlePortal`'s teleport for an entity that left as an arrival (`arrivals` is how many
    /// waited before): its spectators follow it, and the mods' portal event.
    fn finish_portal_departure(
        &mut self,
        arrivals: usize,
        id: u32,
        entry: BlockPos,
        travellers: &[u32],
    ) {
        if self.portals.arrivals.len() > arrivals {
            if let Some(a) = self.portals.arrivals.last() {
                let (plan, uuid) = (a.plan, horizon_client::entity_nbt::uuid(&a.tag));
                self.queue_portal_spectators(travellers, plan, uuid);
            }
            self.native_entity_portal(self.dim.id(), id, [entry.x, entry.y, entry.z]);
        }
    }

    /// A vehicle server players ride, in a region's game, going through the portal at `entry` along `plan`: the
    /// vehicle with its passengers leaves as an arrival for the game that owns its exit (`route_portal_arrivals`),
    /// and the players are handed off by their own trips ([`Game::carry_riders_through_portals`]), which ride it
    /// again once both are there. False when the vehicle could not be taken.
    pub(super) fn send_ridden_vehicle_through_portal(
        &mut self,
        id: u32,
        entry: BlockPos,
        plan: Plan,
    ) -> bool {
        let arrivals = self.portals.arrivals.len();
        let cooldown = self.dimension_changing_delay(id);
        self.queue_vehicle_arrival(id, plan, cooldown);
        self.finish_portal_departure(arrivals, id, entry, &[]);
        self.portals.carried_cooldown.remove(&id);
        self.portals.carried_motion.remove(&id);
        self.portals.carried_at.remove(&id);
        self.portals.arrivals.len() > arrivals
    }

    /// The network ids of the tree `id` heads, when a guest watches through
    /// one of them (`Entity.teleportSpectators` runs for each).
    fn portal_travellers(&self, id: u32) -> Vec<u32> {
        if self.cmds.guest_cameras.is_empty() {
            Vec::new()
        } else {
            self.passenger_tree(id)
        }
    }
    /// Whether the entity with this UUID still waits in `portals.arrivals`
    /// for its exit.
    pub(super) fn arrival_pending(&self, uuid: [i32; 4]) -> bool {
        self.portals
            .arrivals
            .iter()
            .any(|a| horizon_client::entity_nbt::uuid(&a.tag) == Some(uuid))
    }
    /// The chunks of the arrivals still waiting to land in `dim`, for the
    /// streaming `extra` areas that light them: vanilla's portal ticket
    /// (`Entity.teleport` adds `TicketType.PORTAL` at the destination) keeps
    /// the area loaded without a player.
    pub(super) fn arrival_chunks(&self, dim: Dim) -> Vec<(i32, i32)> {
        self.portals
            .arrivals
            .iter()
            .filter(|a| a.plan.dim == dim)
            .map(|a| (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4))
            .collect()
    }
    /// Advance the retry wait only at the start of the active level/region's
    /// arrival pass, never on a late arrival pass or a direct resolve.
    pub(super) fn tick_portal_arrivals(&mut self) {
        if self.remote.is_some() {
            return;
        }
        for arrival in &mut self.portals.arrivals {
            if arrival.plan.dim == self.dim {
                arrival.retry_ticks = arrival.retry_ticks.saturating_sub(1);
            }
        }
        self.land_portal_arrivals();
    }

    /// `ServerLevel.addDuringTeleport`: the entities that arrive in the level in
    /// place join it now, before its entities tick, so a vehicle that crossed
    /// from an earlier level this server tick moves in its new level the same
    /// tick, and one that crossed from a later level stands there until the
    /// next. Only the portal arrivals join; the chunks' entities wait.
    pub(super) fn land_portal_arrivals(&mut self) {
        if self.remote.is_some() || self.portals.arrivals.is_empty() {
            return;
        }
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let waiting = std::mem::take(&mut self.world.loaded_entities);
        horizon_client::spans::time("resolve_arrivals", || self.resolve_arrivals());
        horizon_client::spans::time("spawn_arrivals", || self.spawn_loaded_entities());
        self.world.loaded_entities.extend(waiting);
    }
    /// Entities waiting for the loaded dimension whose exit area is loaded:
    /// their exit portal (found or built) or End destination, position,
    /// turned yaw and motion, and portal cooldown; they join the world with the chunk entities.
    pub(super) fn resolve_arrivals(&mut self) {
        if self.remote.is_some() {
            return;
        }
        let mut i = 0;
        while i < self.portals.arrivals.len() {
            if self.portals.arrivals[i].retry_ticks != 0 {
                i += 1;
                continue;
            }
            let plan = self.portals.arrivals[i].plan;
            let (cx, cz) = (plan.approximate.x >> 4, plan.approximate.z >> 4);
            // A region's game lands what arrives in its own ground: a chunk of the 3x3 another region holds
            // is lit there, not here.
            let ready = plan.dim == self.dim
                && (-1..=1).all(|dz| {
                    (-1..=1).all(|dx| {
                        self.streaming.is_lit(cx + dx, cz + dz)
                            || (dx, dz) != (0, 0) && self.region_lacks_chunk((cx + dx, cz + dz))
                    })
                });
            if !ready {
                i += 1;
                continue;
            }
            let Arrival {
                plan,
                mut tag,
                transferred,
                tnt_used_portal,
                retry_ticks,
                ticket,
            } = self.portals.arrivals.remove(i);
            let motion = horizon_client::entity_nbt::motion(&tag);
            let [yaw, pitch] = horizon_client::entity_nbt::rotation(&tag);
            let was_yaw = yaw;
            // A golem can shoot indefinitely from a ticking chunk. Snowballs
            // normally break on impact, but a frozen exit would bank every shot.
            let snowball = self.exploits.disable_vanilla_chunk_loaders
                && horizon_client::entity_nbt::kind(&tag).as_deref() == Some("minecraft:snowball");
            let (at, motion, [yaw, pitch], pitch_turn) = if plan.end {
                // The End exit column is known before rebuilding the platform.
                if snowball && !self.tickets.levels().entity_ticking(cx, cz) {
                    self.discard_arrival(ticket);
                    continue;
                }
                // Relative.DELTA: the motion is kept.
                let at = self.end_portal_exit(&plan);
                // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                self.place_portal_ticket(Self::chunk_of(at));
                let turn =
                    end_portal_rotation(plan.end_entry, [yaw, pitch], self.level.world_spawn_angle);
                // The riders turn by the spawn's pitch itself (`ROTATION`
                // relatives), each clamped on its own result, not by what
                // the vehicle's clamped pitch change was.
                let pitch_turn = if plan.end_entry {
                    0.0
                } else {
                    self.level.world_spawn_angle[1]
                };
                (at, motion, turn, pitch_turn)
            } else {
                let exit =
                    horizon_client::spans::time("exit_portal", || self.resolve_exit_portal(&plan));
                match exit {
                    Exit::Found(exit) => {
                        let (at, rotation) = self.arrival(&plan, exit);
                        (
                            at,
                            rotate_y(motion, -rotation),
                            [yaw + rotation, pitch],
                            0.0,
                        )
                    }
                    // A region's arrival whose exit has waited past `ARRIVAL_STUCK_TICKS` for ground the region
                    // does not hold lands at the portal closest to its approximate exit (or there) in the region's
                    // own ground, with its motion and rotation as they were: the region does not come home for it,
                    // as it once did to let the server's game search the whole level.
                    Exit::Waiting if self.region_arrivals_stuck() => {
                        (self.arrival_centre(&plan), motion, [yaw, pitch], 0.0)
                    }
                    Exit::Waiting => {
                        // The exit's rectangle reaches a chunk that is not
                        // loaded or lit: its tickets are placed; land once
                        // they are ready.
                        self.portals.arrivals.insert(
                            i,
                            Arrival {
                                tnt_used_portal,
                                retry_ticks,
                                plan,
                                tag,
                                transferred,
                                ticket,
                            },
                        );
                        i += 1;
                        continue;
                    }
                    Exit::Missing => {
                        log::error!("Unable to create a portal, likely target out of worldborder");
                        let retry_ticks = match tag.get("PortalCooldown") {
                            Some(Tag::Int(delay)) if *delay > 0 => *delay,
                            _ => ENTITY_DELAY,
                        } as u32;
                        // No exit can be built now (e.g. the destination's
                        // logical height leaves no placeable height, or the
                        // target is outside the world border): the traveller
                        // has already left its source level, so keep its
                        // arrival queued for a later attempt instead of
                        // discarding it.
                        self.portals.arrivals.insert(
                            i,
                            Arrival {
                                tnt_used_portal,
                                retry_ticks,
                                plan,
                                tag,
                                transferred,
                                ticket,
                            },
                        );
                        i += 1;
                        continue;
                    }
                }
            };
            if !self.claim_arrival(ticket) {
                continue;
            }
            if snowball && !plan.end {
                // Portal search may have chosen a different chunk from the estimate.
                let (x, z) = Self::chunk_of(at);
                if !self.tickets.levels().entity_ticking(x, z) {
                    self.discard_arrival(ticket);
                    continue;
                }
            }
            set_arrival_pose(
                &mut tag,
                at,
                motion,
                [yaw, pitch],
                [yaw - was_yaw, pitch_turn],
            );
            preserve_arrival_cooldown(&mut tag);
            if let Some(uuid) = horizon_client::entity_nbt::uuid(&tag) {
                self.spectators_landed(uuid, at, yaw);
            }
            // `ThrownEnderpearl.teleport`: placePortalTicket where it came out.
            if horizon_client::entity_nbt::kind(&tag).as_deref() == Some("minecraft:ender_pearl") {
                self.place_portal_ticket(Self::chunk_of(at));
            }
            // ServerLevel.addDuringTeleport: a fresh add, not loaded from disk.
            if let Some(TransferredArrivalState::VehicleTree(state)) = transferred {
                let key = Self::chunk_of(at);
                if self.restore_vehicle_tree_state(tag, state).is_some() {
                    self.native_joins_flush(false, 0);
                    self.native_entities_load(self.dim.id(), [key.0, key.1], 1);
                }
                self.arrival_landed(ticket);
                continue;
            }
            super::persist::mark_fresh(&mut tag);
            let immediate = matches!(
                horizon_client::entity_nbt::kind(&tag).as_deref(),
                Some("minecraft:item" | "minecraft:tnt")
            );
            let tag = if tnt_used_portal {
                PendingEntity::after_tnt_portal(tag)
            } else {
                tag.into()
            };
            let key = ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
            if let Some(TransferredArrivalState::Entity(state)) = transferred {
                self.spawn_teleported_entity(key, tag, Some(state));
                self.native_entities_load(self.dim.id(), [key.0, key.1], 1);
                self.arrival_landed(ticket);
                continue;
            }
            if immediate {
                self.spawn_teleported_entity(key, tag, None);
                self.native_entities_load(self.dim.id(), [key.0, key.1], 1);
                self.arrival_landed(ticket);
                continue;
            }
            self.portals.joining.push(ticket);
            match self
                .world
                .loaded_entities
                .iter_mut()
                .find(|(k, _)| *k == key)
            {
                Some((_, tags)) => tags.push(tag),
                None => self.world.loaded_entities.push((key, vec![tag])),
            }
        }
    }

    /// `ItemEntity.teleport` / `PrimedTnt.teleport`: after the recreated server
    /// entity joins, merge its stack now or select the portal-safe blast calculator.
    pub(super) fn spawn_teleported_entity(
        &mut self,
        key: (i32, i32),
        pending: PendingEntity,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // The portal's runtime reason must reach admission before join callbacks;
        // saved NBT alone cannot request TNT's transient blast immunity.
        let (tag, reason) = pending.into_parts();
        let uuid = horizon_client::entity_nbt::uuid(&tag);
        let is_item = matches!(tag.get("id"), Some(Tag::String(kind))
            if kind.0.iter().copied().eq("minecraft:item".encode_utf16()));
        let is_tnt = matches!(tag.get("id"), Some(Tag::String(kind))
            if kind.0.iter().copied().eq("minecraft:tnt".encode_utf16()));
        self.spawn_loaded_entity_reason(key, tag, transferred, reason);
        if !is_item && !is_tnt {
            return;
        }
        // Construction and join callbacks can insert, cancel, or remove rows.
        // Resolve the surviving arrival by the resident UUID index after them.
        let Some(entity) = uuid.and_then(|uuid| {
            self.entity_by_uuid(mod_api::EntityUuid(
                horizon_client::lan::playerdata::ints_uuid(uuid),
            ))
        }) else {
            return;
        };
        let id = entity.id();
        if is_tnt {
            let location = self
                .resident_entities
                .table
                .borrow_mut()
                .server_admitted_identity(id, |at| self.locate_resident_owner(at))
                .map(|(at, _, _)| at);
            if let Some(i) = location.and_then(|at| self.tnts.locate(at.join)) {
                self.tnts[i].used_portal = true;
            }
        } else {
            let mut items = self.dropped.lift();
            let mut arrival = None;
            let mut removed: Vec<_> = items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    if item.id == id {
                        arrival = Some(i);
                    }
                    self.persist
                        .removals
                        .contains(&super::commands::Target::Item(item.id))
                })
                .collect();
            if let Some(item) = arrival {
                let mut cells = horizon_client::entities::ItemCells::new(&items);
                self.merge_dropped(&mut items, &mut removed, &mut cells, item, false);
            }
            let mut removed = removed.into_iter();
            // A logically removed row belongs to the native removal sweep, not
            // this merge's structural retirement.
            items.retain(|item| {
                !removed.next().unwrap()
                    || self
                        .persist
                        .removals
                        .contains(&super::commands::Target::Item(item.id))
            });
            self.put_back_dropped(items);
        }
    }

    /// `FallingBlockEntity.tick`: block effects mark its portal, then
    /// `Entity.handlePortal` transfers it before the landing branch runs.
    pub(in crate::game) fn falling_through_portal(
        &mut self,
        f: &mut super::FallingBlock,
    ) -> Option<Dim> {
        if self.remote.is_some() {
            return None;
        }
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let half = f64::from(0.98_f32) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(f.position.x - half, f.position.y, f.position.z - half),
            Vec3::new(
                f.position.x + half,
                f.position.y + f64::from(0.98_f32),
                f.position.z + half,
            ),
        );
        let entry = self.swept_portal_box(f.previous, f.position, bounds, &mut sections);
        self.portals.level.sections = sections;
        let delay = self.dimension_changing_delay(f.id);
        if let Some(entry) = entry {
            f.portal.set_inside(entry, delay);
        }
        let entry = f.portal.handle(true, 0, delay)?;
        let plan = self.entity_plan(entry, f.position, 0.98, 0.98, false);
        // An untracked block (id 0) has no handle to ask about.
        let allowed = if f.id == 0 {
            self.may_enter(plan.dim)
        } else {
            self.with_entity_held_out(f.id, |game| game.may_travel_through(f.id, &plan))
        };
        if !allowed {
            return None;
        }
        let uuid = f.saved.as_ref().map_or_else(
            || {
                if f.id == 0 {
                    horizon_client::save::random_uuid()
                } else {
                    self.uuid_for(f.id)
                }
            },
            |saved| saved.0,
        );
        let modelled = horizon_client::entity_nbt::falling_block_to_nbt(
            self.state_to_nbt(f.state),
            f.position,
            f.velocity,
            f.age,
            f.drop_item,
            f.damage,
            f.fall_distance,
            f.on_ground,
            f.rotation,
            uuid,
        );
        let mut tag = super::persist::with_raw(modelled, f.saved.as_ref().map(|s| &s.1));
        if let Tag::Compound(fields) = &mut tag {
            fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
            if f.no_gravity {
                fields.insert("NoGravity".into(), Tag::Byte(1));
            } else {
                fields.remove(&"NoGravity".into());
            }
        }
        let transferred = if f.id != 0 {
            super::persist::write_attachments(&mut tag, f.id, &self.entity_attachments);
            let state = self.take_transferred_entity_state(f.id);
            self.forget_entity(f.id);
            Some(TransferredArrivalState::Entity(state))
        } else {
            None
        };
        self.queue_arrival(plan, tag, transferred, None, false);
        // Entity.teleportSpectators: the guests watching the block go with it.
        if f.id != 0 {
            self.queue_portal_spectators(&[f.id], plan, Some(uuid));
        }
        Some(plan.dim)
    }

    // ---- persistence ----

    fn arrivals_path(&self) -> std::path::PathBuf {
        self.world_root
            .join("data")
            .join("horizon_portal_arrivals.dat")
    }
    /// The waiting entities of the open world (read once).
    pub(super) fn load_portal_arrivals(&mut self) {
        // A region's game: the server's game holds the saved ones.
        if self.portals.loaded || self.remote.is_some() || self.regions.link.is_some() {
            return;
        }
        self.portals.loaded = true;
        let path = self.arrivals_path();
        let list = match horizon_client::save::try_read_dat(&path) {
            Ok(root) => match root.get("arrivals") {
                Some(Tag::List(list)) => list.clone(),
                _ => return self.keep_unreadable_arrivals("it has no list of arrivals".into()),
            },
            Err(horizon_client::save::DatIssue::Missing) => return,
            Err(horizon_client::save::DatIssue::Unreadable(why)) => {
                return self.keep_unreadable_arrivals(why);
            }
        };
        let unknown = self.place_saved_arrivals(list);
        if unknown > 0 {
            log::warn!(
                "{}: {unknown} entities on their way through a portal did not read, or their level is not there; they \
                 stay in the file",
                path.display()
            );
        }
    }

    /// Puts the saved arrivals of `list` on the server's list, and here to land. How many this world cannot place:
    /// those only stay on the list.
    fn place_saved_arrivals(&mut self, list: Vec<Tag>) -> usize {
        let (mut known, mut arrivals, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
        for mut saved in list {
            if let Some(tag) = saved.get_mut("entity") {
                super::persist::repair_legacy_villager_pickup(tag);
            }
            match arrival_from_tag(&saved) {
                Some(arrival) => {
                    known.push(saved);
                    arrivals.push(arrival);
                }
                None => unknown.push(saved),
            }
        }
        let left = unknown.len();
        let tickets = (self.regions.tasks.arrivals).load(self.queue_id(), known, unknown);
        for (arrival, ticket) in arrivals.iter_mut().zip(tickets) {
            arrival.ticket = ticket;
        }
        self.portals.arrivals.extend(arrivals);
        left
    }

    /// A mod opened a level in the running world: the saved arrivals that waited for it can land.
    pub(super) fn place_arrivals_of_new_level(&mut self) {
        let unknown = self.regions.tasks.arrivals.take_unknown();
        if !unknown.is_empty() {
            self.place_saved_arrivals(unknown);
        }
    }
    /// The world starts over in place: nobody is on their way any more, and the file's entities belonged to the old
    /// one.
    pub(super) fn forget_portal_trips(&mut self) {
        self.load_portal_arrivals();
        self.regions.tasks.arrivals.clear();
        self.portals = Portals {
            // The active level is the mod's own: its entities' portal processes and cooldowns stay.
            level: LevelPortals {
                entities: std::mem::take(&mut self.portals.level.entities),
                ..Default::default()
            },
            loaded: true,
            unreadable: self.portals.unreadable.take(),
            ..Default::default()
        };
    }
    fn keep_unreadable_arrivals(&mut self, why: String) {
        log::error!(
            "{}: {why}; the entities in it that were on their way through a portal are missing. The file is kept",
            self.arrivals_path().display()
        );
        self.portals.unreadable = Some(why);
    }
    /// Write the entities on their way through a portal, whichever game or queue has them, when they changed. The
    /// metadata writer syncs the file and puts it in place; `wait` waits for that. Whether it worked is
    /// [`Self::check_portal_arrivals_saved`]'s to say.
    ///
    /// The file and the chunks are not written at one moment (#25473): an entity that left or landed around a save can
    /// be in both.
    pub(super) fn save_portal_arrivals(&mut self, wait: bool) {
        // The server's game writes the file for all of them.
        if self.remote.is_some() || self.regions.link.is_some() {
            return;
        }
        // Never written before it was read.
        self.load_portal_arrivals();
        let shared = &self.regions.tasks.arrivals;
        let Some(list) = shared.to_save() else {
            return;
        };
        let (path, failed) = (self.arrivals_path(), shared.failed());
        if let Some(why) = &self.portals.unreadable {
            if let Err(e) = horizon_client::save::set_aside_unreadable(&path, why) {
                log::error!("the entities on their way through a portal are not saved: {e}");
                failed.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
            self.portals.unreadable = None;
        }
        let root = Tag::compound([("arrivals", Tag::List(list))]);
        let dat = horizon_client::save::LevelDat::durable(path, root).set_on_failure(failed);
        let mut saved = self.world_writes.write(dat);
        if wait && saved.is_ok() {
            saved = self.world_writes.flush();
        }
        if let Err(e) = saved {
            log::error!("the entities on their way through a portal may not be saved: {e}");
        }
    }

    /// A failed quarantine never reached the metadata writer. It too makes the save incomplete.
    pub(super) fn check_portal_arrivals_saved(&self) -> horizon_client::Result<()> {
        if self.regions.tasks.arrivals.write_failed() {
            let path = self.arrivals_path();
            return Err(format!("{} was not written", path.display()).into());
        }
        Ok(())
    }

    /// The server's game has written the entities of all its levels for the save `save`
    /// ([`ArrivalList::begin_save`](super::region_arrivals::ArrivalList::begin_save)), and asked the regions for
    /// theirs with `round`.
    pub(super) fn arrivals_saved_here(&mut self, save: u64, round: u64) {
        self.portals.saving = Some((save, round));
        self.finish_arrivals_save();
    }

    /// A region that wrote its part of the save rounds up to `saved` comes home. When the open save still waits for
    /// it, that save is never complete: what landed waits for the next one.
    pub(super) fn arrivals_region_home(&mut self, saved: u64) {
        if (self.portals.saving).is_some_and(|(_, round)| saved < round) {
            self.portals.saving = None;
            self.pending_autosave_notification = false;
        }
    }

    /// The region round may still queue a replacement of the arrivals file.
    pub(super) fn portal_arrivals_save_pending(&self) -> bool {
        self.portals.saving.is_some()
    }

    /// Takes what a save has in its new level off the list, once every region has written its part and the writers
    /// have it all on the disk. Whether that was now: the file is to be written again then.
    pub(super) fn finish_arrivals_save(&mut self) -> bool {
        let Some((save, round)) = self.portals.saving else {
            return false;
        };
        if !self.regions_have_saved(round) || !self.level_saves().all(|save| save.settled()) {
            return false;
        }
        self.portals.saving = None;
        self.regions.tasks.arrivals.saved(save);
        true
    }
}

/// Portal arrivals on their way from one game of a server to another (a region's, the server thread's).
pub(super) struct ArrivalParcel(Vec<Arrival>);

impl ArrivalParcel {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    /// An arrival with this ticket.
    #[cfg(test)]
    pub(super) fn of(ticket: super::region_arrivals::Ticket) -> Self {
        Self(vec![Arrival {
            tnt_used_portal: false,
            retry_ticks: 0,
            plan: Plan::end_portal(Dim::End, Dim::Overworld, BlockPos::new(0, 64, 0), 0.9, 1.4),
            tag: Tag::Int(0),
            transferred: None,
            ticket,
        }])
    }

    /// Only the arrivals whose ticket `keep` says yes to.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(super::region_arrivals::Ticket) -> bool) {
        self.0.retain(|a| keep(a.ticket));
    }
}

impl Game<'_> {
    /// The arrivals `route` sends elsewhere (by their level and approximate chunk), taken out, one parcel for
    /// each place in the order first met; the others stay.
    pub(super) fn take_arrivals_by<K: PartialEq + Copy>(
        &mut self,
        route: impl Fn(Dim, (i32, i32)) -> Option<K>,
    ) -> Vec<(K, ArrivalParcel)> {
        let mut out: Vec<(K, ArrivalParcel)> = Vec::new();
        if self.portals.arrivals.is_empty() {
            return out;
        }
        let mut kept = Vec::new();
        for a in std::mem::take(&mut self.portals.arrivals) {
            let chunk = (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4);
            match route(a.plan.dim, chunk) {
                None => kept.push(a),
                Some(k) => match out.iter_mut().find(|(o, _)| *o == k) {
                    Some((_, p)) => p.0.push(a),
                    None => out.push((k, ArrivalParcel(vec![a]))),
                },
            }
        }
        self.portals.arrivals = kept;
        out
    }

    /// Arrivals another game handed to this one, with both at rest: they land here once their exit is ready. A
    /// region's game has its link by then, which says whose they are.
    pub(super) fn give_arrivals(&mut self, mut parcel: ArrivalParcel) {
        let shared = &self.regions.tasks.arrivals;
        shared.hold(self.queue_id(), &mut parcel);
        self.add_arrivals(parcel);
    }

    /// Arrivals that are this game's on the server's list already.
    pub(super) fn add_arrivals(&mut self, parcel: ArrivalParcel) {
        self.portals.arrivals.extend(parcel.0);
    }

    /// The arrivals the region `gone` still held when the watchdog let it go, for this game: made again from the
    /// server's list, as after a restart. Its own copies, if it ever wakes, land nowhere.
    pub(super) fn take_over_arrivals(&mut self, gone: super::region_map::RegionId) {
        let shared = &self.regions.tasks.arrivals;
        for (ticket, saved) in shared.take_over(gone, self.queue_id()) {
            if let Some(arrival) = arrival_from_tag(&saved) {
                self.portals.arrivals.push(Arrival { ticket, ..arrival });
            }
        }
    }

    /// Whether any entity portal arrivals are still waiting to land in this game.
    pub(super) fn has_portal_arrivals(&self) -> bool {
        !self.portals.arrivals.is_empty()
    }

    /// How many arrivals wait for the level in place.
    pub(super) fn arrivals_waiting_here(&self) -> usize {
        self.portals
            .arrivals
            .iter()
            .filter(|a| a.plan.dim == self.dim)
            .count()
    }

    /// Whether this is a region's game whose arrivals have waited for their exit longer than
    /// `ARRIVAL_STUCK_TICKS`.
    fn region_arrivals_stuck(&self) -> bool {
        self.regions.link.is_some()
            && self.regions.crossing.arrivals_stuck > super::region_entities::ARRIVAL_STUCK_TICKS
    }

    /// Whether chunk `chunk` belongs to another game of this level (not this region's ground, or
    /// owned by a resident region when this is the server's game): this game's streamer will never
    /// load or light it.
    pub(super) fn region_lacks_chunk(&self, chunk: (i32, i32)) -> bool {
        if let Some(l) = self.regions.link.as_ref() {
            return l
                .shared
                .map
                .owner_of_chunk(chunk)
                .is_none_or(|o| o.id != l.id);
        }
        self.regions
            .resident
            .get(&self.dim)
            .is_some_and(|set| !set.shared.server_owns(chunk))
    }

    /// Mob `id` on its way through a Nether portal into the level in place, its exit near `approximate`
    /// (`send_through_portal`, without the portal it went through).
    #[cfg(test)]
    pub(super) fn send_mob_to_exit(&mut self, id: u32, approximate: BlockPos) {
        let m = self.mobs.iter().find(|m| m.id == id).expect("the mob");
        let plan = Plan {
            dim: self.dim,
            approximate,
            entry_x_axis: true,
            offset: Vec3::new(0.5, 0.0, 0.5),
            width: m.width(),
            height: m.height(),
            end: false,
            end_entry: false,
        };
        let (tag, state) = self.take_vehicle_tree_transfer(id).expect("its tree");
        self.remove_portal_vehicle_tree(id);
        let state = TransferredArrivalState::VehicleTree(state);
        self.queue_arrival(plan, tag, Some(state), None, false);
    }
}

fn arrival_unsaved(a: &Arrival) -> bool {
    matches!(&a.transferred, Some(TransferredArrivalState::Entity(s)) if s.is_unsaved())
        || matches!(&a.transferred, Some(TransferredArrivalState::VehicleTree(t)) if t.state.is_unsaved())
}

#[cfg(test)]
mod tests {
    use super::super::server_travel::TravelCause;
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    };

    #[test]
    #[ignore = "daily"]
    fn portal_capture_preserves_rejected_objects_and_reverses_admission() {
        with_gate(|game, _, _| {
            game.options.execution_role =
                super::super::execution_role::ExecutionRole::IntegratedServer;
            game.options.game_dir = Some(
                std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                    .join("portal-tree"),
            );
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            assert!(game.run_command(r#"summon minecraft:pig 0 64 0 {UUID:[I;0,0,0,175],Tags:["portal_root"],Passengers:[{id:"minecraft:pig",UUID:[I;0,0,0,175],Passengers:[{id:"minecraft:pig",UUID:[I;0,0,0,176]}]}]}"#));
            let root = game
                .mobs
                .iter()
                .find(|m| {
                    game.persist_raw(m.id).is_some_and(|t| {
                        horizon_client::entity_nbt::uuid(t) == Some([0, 0, 0, 175])
                    })
                })
                .unwrap()
                .id;
            let child = game.mob_passenger_ids(root)[0];
            let leaf = game.mob_passenger_ids(child)[0];
            assert!(!game.mobs.iter().any(|m| m.id == child));
            game.tickets.add_portal((0, 0));
            game.update_chunk_tickets();
            assert!(game.entity_ticking_area()(0, 0));
            game.set_portal_cooldown(leaf);
            let cooldown = game.portals.level.entities[&leaf].cooldown;
            game.handle_entity_portals();
            assert_eq!(game.portals.level.entities[&leaf].cooldown, cooldown);
            game.send_through_portal(root, BlockPos::new(0, 64, 0));
            assert!(game.mob_object(root).is_none());
            assert!(game.mob_object(child).is_none());
            assert!(game.mob_object(leaf).is_none());
            // Land the queued payload through the real arrival transform/adoption path.
            game.portals.arrivals[0].plan = Plan::end_portal(
                Dim::Overworld,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.9,
                0.9,
            );
            assert_eq!(game.dim, Dim::Overworld);
            game.enter_level(Dim::End).unwrap();
            assert_eq!(game.dim, Dim::End);
            let target = game.portals.arrivals[0].plan.approximate;
            for z in (target.z >> 4) - 1..=(target.z >> 4) + 1 {
                for x in (target.x >> 4) - 1..=(target.x >> 4) + 1 {
                    game.streaming
                        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(x, z));
                }
            }
            game.resolve_arrivals();
            assert!(game.portals.arrivals.is_empty());
            let new_root = game
                .mob_objects()
                .find(|m| m.extra.mount.is_none())
                .unwrap()
                .id;
            let new_child = game.mob_passenger_ids(new_root)[0];
            let new_leaf = game.mob_passenger_ids(new_child)[0];
            assert!(!game.mobs.iter().any(|m| m.id == new_root));
            assert!(game.mobs.iter().any(|m| m.id == new_child));
            assert!(game.mobs_below_off_level().contains(&new_child));
            assert!(game.mobs_below_off_level().contains(&new_leaf));
            assert_eq!(
                game.portals.level.entities[&new_root].cooldown,
                ENTITY_DELAY
            );
            assert!(
                game.persist_raw(new_root)
                    .unwrap()
                    .get("horizon:fresh_add")
                    .is_none()
            );
        });
    }

    /// Cancels the travel of the entity whose id `spare` holds, and logs each
    /// (entity, dimension, cause) it is asked.
    struct Gate {
        spare: Arc<AtomicU32>,
        heard: Arc<Mutex<Vec<(u32, String, String)>>>,
        discard: bool,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Gate {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            e: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            if self.spare.load(Ordering::Relaxed) == 1004
                && !e.mounting
                && e.entity == 102
                && let Some(sibling) = host.entity(103)
            {
                assert!(sibling.discard(host));
            }
            mod_api::Flow::Continue
        }

        fn entity_travel_to_dimension(
            &self,
            host: &mut dyn mod_api::ServerHost,
            e: &mut mod_api::EntityTravelToDimensionEvent,
        ) -> mod_api::Flow {
            self.heard.lock().unwrap().push((
                e.entity.id(),
                e.dimension.to_string(),
                e.cause.to_string(),
            ));
            let attack = self.spare.load(Ordering::Relaxed);
            if attack == 1001
                && e.entity.id() == 102
                && self
                    .heard
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| e.0 == 102)
                    .count()
                    == 1
            {
                let root = mod_api::EntityRef::new(e.entity.epoch(), 101);
                assert!(root.start_riding(host, e.entity, true));
            }
            if attack == 1002 && e.entity.id() == 102 {
                assert!(mod_api::EntityRef::new(e.entity.epoch(), 103).discard(host));
            }
            if self.discard {
                assert!(e.entity.discard(host));
                return mod_api::Flow::Continue;
            }
            if e.entity.id() == self.spare.load(Ordering::Relaxed) {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    /// Runs `test` with a `Gate` installed, on a server with guests 12 and 13.
    fn with_gate(test: impl FnOnce(&mut Game<'_>, &AtomicU32, &Mutex<Vec<(u32, String, String)>>)) {
        with_gate_mode(false, test);
    }

    fn with_gate_mode(
        discard: bool,
        test: impl FnOnce(&mut Game<'_>, &AtomicU32, &Mutex<Vec<(u32, String, String)>>),
    ) {
        let spare = Arc::new(AtomicU32::new(0));
        let heard = Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "gate",
            Box::new(Gate {
                spare: Arc::clone(&spare),
                heard: Arc::clone(&heard),
                discard,
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.options.dedicated = Some(Vec::new());
                test(game, &spare, &heard);
            });
        });
    }

    /// #11318: a pearl goes through a portal as the other thrown items do, and
    /// `ThrownEnderpearl.canTeleport` keeps it in the End until its owner saw the credits.
    #[test]
    #[ignore = "daily"]
    fn a_pearl_leaves_through_portals_but_not_the_end_before_its_owners_credits() {
        use horizon_client::projectiles::{Projectile, ProjectileKind};
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            let entry = BlockPos::new(8, 64, 8);
            let throw = |game: &mut Game<'_>, id| {
                let at = Vec3::new(8.5, 64.5, 8.5);
                let mut pearl = Projectile::new(ProjectileKind::EnderPearl, at, None);
                pearl.id = id;
                pearl.owner_uuid = Some(horizon_client::lan::playerdata::uuid_ints(12));
                game.creatures.projectiles.push(pearl);
                game.send_through_portal(id, entry);
                game.creatures.projectiles.iter().all(|p| p.id != id)
            };
            let chunk = || std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0));
            game.world.chunks.insert((0, 0), chunk());
            assert!(throw(game, 501), "the pearl stays at a Nether portal");
            assert_eq!(game.portals.arrivals[0].plan.dim, Dim::Nether);

            game.enter_level(Dim::End).unwrap();
            game.world.chunks.insert((0, 0), chunk());
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("execute in the_end run setblock 8 64 8 end_portal"));
            for (id, seen_credits) in [(502, false), (503, true)] {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.seen_credits = seen_credits);
                assert_eq!(throw(game, id), seen_credits, "credits {seen_credits}");
            }
            assert_eq!(
                game.portals.arrivals.last().unwrap().plan.dim,
                Dim::Overworld
            );
            // The owner can be playing in another region when the pearl reaches the portal.
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(12, |g| g.seen_credits = false);
            hub.publish_roster();
            let index = hub.guests.iter().position(|g| g.conn == 12).unwrap();
            hub.guests.remove(index);
            assert!(
                !throw(game, 504),
                "the owner in another region has not seen the credits"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_follows_the_class_then_the_first_passenger() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.boats.push(super::super::boats::Boat::new(
                101,
                Arc::from("oak"),
                Vec3::ZERO,
                0.0,
            ));
            game.carts.push(super::super::minecarts::Minecart::new(
                103,
                super::super::minecarts::CartKind::Rideable,
                Vec3::ZERO,
            ));
            let mob = |name: &str, id| {
                let kind = game.res.mob_types().get(name).unwrap().clone();
                horizon_client::mobs::Mob::new(id, kind, Vec3::ZERO, 0.0)
            };
            let (cow, pig) = (mob("minecraft:cow", 102), mob("minecraft:pig", 104));
            game.mobs.push(cow);
            game.mobs.push(pig);
            assert_eq!(game.dimension_changing_delay(12), 10);
            let mut projectile = horizon_client::projectiles::Projectile::new(
                horizon_client::projectiles::ProjectileKind::Snowball,
                Vec3::ZERO,
                None,
            );
            projectile.id = 106;
            game.creatures.projectiles.push(projectile);
            assert_eq!(game.dimension_changing_delay(106), 2);
            let entry = BlockPos::new(0, 64, 0);
            // Boats and minecarts (`VehicleEntity`) are 10 whoever rides them;
            // a mob vehicle follows its first passenger. Riders: none, mob
            // only, player first, player then mob, then mob first.
            for (vehicle, by_class) in [(101, true), (103, true), (104, false)] {
                for (player, mob_order, by_rider) in [
                    (false, None, 300),
                    (false, Some(20), 300),
                    (true, None, 10),
                    (true, Some(20), 10),
                    (true, Some(-10), 300),
                ] {
                    let expected = if by_class { 10 } else { by_rider };
                    game.lan.as_mut().unwrap().hub.update_guest(12, |g| {
                        g.vehicle = player.then_some(vehicle);
                        g.vehicle_order = 0;
                    });
                    game.mobs[0].extra.mount = mob_order.map(|_| vehicle);
                    game.mobs[0].extra.vehicle_order = mob_order.unwrap_or_default();
                    assert_eq!(
                        game.dimension_changing_delay(vehicle),
                        expected,
                        "vehicle {vehicle}, player {player}, mob {mob_order:?}"
                    );
                    portal_cooldown_keeps_the_process(game, vehicle, entry, expected);
                }
            }
        });
    }

    /// `Entity.setPortalCooldown` sets only the cooldown; the restart and
    /// the portal process use the same delay.
    fn portal_cooldown_keeps_the_process(
        game: &mut Game<'_>,
        id: u32,
        entry: BlockPos,
        expected: i32,
    ) {
        game.portals.level.entities.insert(
            id,
            PortalState {
                cooldown: 0,
                process: Some(horizon_client::nether_portal::Process {
                    entry,
                    time: 7,
                    inside: true,
                }),
            },
        );
        game.set_portal_cooldown(id);
        let state = game.portals.level.entities.get_mut(&id).unwrap();
        assert_eq!(state.cooldown, expected);
        let process = state.process.unwrap();
        assert_eq!(process.entry, entry);
        assert_eq!(process.time, 7);
        assert!(process.inside);
        state.cooldown = 1;
        assert!(game.restart_portal_cooldown(id));
        assert_eq!(game.portals.level.entities[&id].cooldown, expected);
        let delay = game.dimension_changing_delay(id);
        let state = game.portals.level.entities.get_mut(&id).unwrap();
        assert_eq!(state.handle(true, 0, delay), Some(entry));
        assert_eq!(state.cooldown, expected);
        assert_eq!(state.handle(true, 0, delay), None);
        assert_eq!(state.cooldown, expected - 1);
    }

    /// Leaving the End turns riders by the spawn's pitch as well as yaw
    /// (`Entity.calculatePassengerTransition` through
    /// `PositionMoveRotation.calculateAbsolute`, clamped to ±90), like the
    /// vehicle; a nether crossing turns neither.
    #[test]
    fn resolved_arrival_turns_passenger_pitch_with_the_vehicle() {
        let rotation = |yaw: f32, pitch: f32| {
            Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())])
        };
        let rider = Tag::compound([
            ("Pos", doubles([1.0, 2.0, 3.0])),
            ("Rotation", rotation(10.0, 80.0)),
            (
                "Passengers",
                Tag::List(vec![Tag::compound([
                    ("Pos", doubles([1.0, 3.0, 3.0])),
                    ("Rotation", rotation(-5.0, 5.0)),
                ])]),
            ),
        ]);
        let mut tag = Tag::compound([
            ("Pos", doubles([0.0, 0.0, 0.0])),
            ("Rotation", rotation(0.0, 0.0)),
            ("Passengers", Tag::List(vec![rider])),
        ]);
        // Out of the End at a spawn pitched 20 degrees down: the rider at
        // pitch 80 clamps to 90, the nested one takes the full turn.
        set_arrival_pose(
            &mut tag,
            Vec3::new(64.0, 48.0, 64.0),
            Vec3::ZERO,
            [30.0, 20.0],
            [30.0, 20.0],
        );
        let riders = match tag.get("Passengers") {
            Some(Tag::List(riders)) => riders,
            other => panic!("passengers lost: {other:?}"),
        };
        assert_eq!(
            horizon_client::entity_nbt::rotation(&riders[0]),
            [40.0, 90.0]
        );
        let nested = match riders[0].get("Passengers") {
            Some(Tag::List(nested)) => nested,
            other => panic!("nested passenger lost: {other:?}"),
        };
        assert_eq!(
            horizon_client::entity_nbt::rotation(&nested[0]),
            [25.0, 25.0]
        );
        assert_eq!(
            horizon_client::entity_nbt::position(&riders[0]),
            Some(Vec3::new(65.0, 50.0, 67.0))
        );
    }

    #[test]
    fn resolved_arrival_keeps_source_cooldown() {
        for cooldown in [2, 10, 300] {
            let mut tag = Tag::compound([("PortalCooldown", Tag::Int(cooldown))]);
            set_arrival_pose(&mut tag, Vec3::ZERO, Vec3::ZERO, [90.0, 0.0], [90.0, 0.0]);
            assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(cooldown)));
            assert_eq!(horizon_client::entity_nbt::position(&tag), Some(Vec3::ZERO));
        }
    }

    /// `EntityTravelToDimensionEvent` for server players: both are asked with
    /// their own id, the target level and the cause; the spared one stays, the
    /// other may go.
    #[test]
    #[ignore = "daily"]
    fn a_mod_cancels_one_players_travel_and_allows_the_other() {
        with_gate(|game, spare, heard| {
            // Guests 12 and 13 are entities 12 and 13.
            spare.store(12, Ordering::Relaxed);
            assert!(!game.server_player_travel_allowed(12, Dim::Nether, TravelCause::NetherPortal));
            assert!(game.server_player_travel_allowed(13, Dim::End, TravelCause::EndPortal));
            assert_eq!(
                *heard.lock().unwrap(),
                [
                    (
                        12,
                        "minecraft:the_nether".to_owned(),
                        "nether_portal".to_owned()
                    ),
                    (13, "minecraft:the_end".to_owned(), "end_portal".to_owned()),
                ]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn canceling_a_guest_portal_trip_keeps_cooldowns_separate() {
        with_gate(|game, spare, heard| {
            spare.store(12, Ordering::Relaxed);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let entry = BlockPos::new(3, 64, 5);
            let block = game
                .pack
                .assets
                .registry
                .default_state("minecraft:nether_portal")
                .unwrap();
            game.world.set(entry.x, entry.y, entry.z, block).unwrap();
            let delay = game
                .ui
                .rules
                .int_at(horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY);
            game.portals.player.cooldown = 6;
            let host = game.lan.as_mut().unwrap();
            for (conn, x) in [(12, 3.5), (13, 8.5)] {
                host.hub.update_guest(conn, |g| {
                    g.loaded = true;
                    g.position = [x, 64.0, 5.5];
                    g.previous_position = g.position;
                    g.motion = Some(Box::new(
                        horizon_client::motion::PlayerMotion::new(
                            game.motion,
                            Vec3::new(x, 64.0, 5.5),
                        )
                        .unwrap(),
                    ));
                });
            }
            host.play.entry(12).or_default().portal.process =
                Some(horizon_client::nether_portal::Process {
                    entry,
                    time: delay,
                    inside: false,
                });
            host.play.entry(13).or_default().portal.cooldown = 4;

            game.tick_server_travel();

            assert_eq!(
                *heard.lock().unwrap(),
                [(
                    12,
                    "minecraft:the_nether".to_owned(),
                    "nether_portal".to_owned()
                )]
            );
            assert!(!game.on_server_trip(12));
            let play = &game.lan.as_ref().unwrap().play;
            assert_eq!(play[&12].portal.cooldown, PLAYER_DELAY);
            assert!(play[&12].portal.process.is_none());
            assert_eq!(play[&13].portal.cooldown, 3);
            assert_eq!(game.portals.player.cooldown, 6);
            assert!(game.portals.player.process.is_none());
        });
    }

    /// The same for two dropped items at a Nether portal: the spared one is
    /// still in the level and waits for no arrival, the other has left it for
    /// one.
    #[test]
    #[ignore = "daily"]
    fn a_mod_cancels_one_items_portal_trip_and_allows_the_other() {
        with_gate(|game, spare, heard| {
            let stone = || horizon_client::items::ItemStack::new("minecraft:stone", 1);
            game.spawn_item(stone(), [0.5, 64.0, 0.5], [0.0; 3], 0);
            game.spawn_item(stone(), [2.5, 64.0, 0.5], [0.0; 3], 0);
            let ids: Vec<u32> = game.dropped.iter().map(|d| d.id).collect();
            assert_eq!(ids.len(), 2);
            spare.store(ids[0], Ordering::Relaxed);
            for id in &ids {
                game.send_through_portal(*id, BlockPos::new(0, 64, 0));
            }
            let left: Vec<u32> = game.dropped.iter().map(|d| d.id).collect();
            assert_eq!(left, [ids[0]]);
            assert_eq!(game.portals.arrivals.len(), 1);
            assert_eq!(game.portals.arrivals[0].plan.dim, Dim::Nether);
            assert_eq!(
                game.portals.arrivals[0].tag.get("PortalCooldown"),
                Some(&Tag::Int(300))
            );
            let nether = || "minecraft:the_nether".to_owned();
            let cause = || "nether_portal".to_owned();
            assert_eq!(
                *heard.lock().unwrap(),
                [(ids[0], nether(), cause()), (ids[1], nether(), cause())]
            );
        });
    }

    /// `AbstractArrow.stepMoveAndHit` and the thrown items' ticks handle the portal before the hit,
    /// and hit if the projectile is still there: one a mod keeps ends in the wall behind the portal,
    /// in the same tick. The mod hears of each trip once.
    #[test]
    #[ignore = "daily"]
    fn a_projectile_a_mod_keeps_from_a_portal_hits_what_is_behind_it() {
        use horizon_client::projectiles::{Projectile, ProjectileKind};
        with_gate(|game, spare, heard| {
            let empty = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), Arc::new(empty));
            for (x, name) in [(2, "minecraft:nether_portal"), (3, "minecraft:stone")] {
                let state = game.pack.assets.registry.default_state(name).unwrap();
                game.world.set(x, 64, 0, state).unwrap();
            }
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            let (from, velocity) = (Vec3::new(0.5, 64.5, 0.5), Vec3::new(3.0, 0.0, 0.0));
            for kept in [false, true] {
                for kind in ["arrow", "snowball", "trident"] {
                    game.next_entity += 1;
                    let id = game.next_entity;
                    spare.store(if kept { id } else { 0 }, Ordering::Relaxed);
                    heard.lock().unwrap().clear();
                    let waiting = game.portals.arrivals.len();
                    if kind == "trident" {
                        let mut t =
                            super::super::trident::ThrownTrident::remote(id, from, 0.0, 0.0);
                        t.velocity = velocity;
                        game.tridents.push(t);
                    } else {
                        let kind = match kind {
                            "arrow" => ProjectileKind::Arrow {
                                base_damage: 2.0,
                                critical: false,
                                effect: None,
                            },
                            _ => ProjectileKind::Snowball,
                        };
                        let mut p = Projectile::new(kind, from, None);
                        (p.id, p.velocity) = (id, velocity);
                        game.creatures.projectiles.push(p);
                    }
                    game.tick_tridents();
                    game.tick_projectiles_now().unwrap();
                    game.find_entity_portals();
                    let label = format!("{kind}, kept: {kept}");
                    assert_eq!(heard.lock().unwrap().len(), 1, "{label}");
                    let left = game.portals.arrivals.len() - waiting;
                    assert_eq!(left, usize::from(!kept), "{label}");
                    // In the wall: a snowball is gone, the others stick.
                    let arrow = game.creatures.projectiles.iter().find(|p| p.id == id);
                    let trident = game.tridents.iter().find(|t| t.id == id);
                    let stuck = arrow.map(|p| p.stuck).or(trident.map(|t| t.in_ground));
                    assert_eq!(
                        stuck,
                        (kept && kind != "snowball").then_some(true),
                        "{label}"
                    );
                }
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn discarded_item_does_not_travel() {
        with_gate_mode(true, |game, _, heard| {
            game.spawn_item(
                horizon_client::items::ItemStack::new("minecraft:stone", 1),
                [0.5, 64.0, 0.5],
                [0.0; 3],
                0,
            );
            let id = game.dropped[0].id;
            game.send_through_portal(id, BlockPos::new(0, 64, 0));
            assert!(game.portals.arrivals.is_empty());
            assert_eq!(heard.lock().unwrap().len(), 1);
            assert!(game.level_entity(id as i32).is_none());
            assert_eq!(game.persist.removals.len(), 1);
            game.native_removals_flush();
            assert!(game.dropped.is_empty());
            assert!(game.persist.removals.is_empty());
            game.native_removals_flush();
            assert!(game.dropped.is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn discarded_mob_and_tnt_do_not_travel() {
        with_gate_mode(true, |game, _, heard| {
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                101,
                kind,
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            ));
            game.spawn_primed_tnt(BlockPos::new(2, 64, 0), false, None, None);
            let tnt = game.tnts.last().unwrap().id;
            for id in [101, tnt] {
                game.send_through_portal(id, BlockPos::new(0, 64, 0));
                assert!(game.level_entity(id as i32).is_none());
            }
            assert!(game.portals.arrivals.is_empty());
            assert_eq!(heard.lock().unwrap().len(), 2);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn refused_mob_passenger_stays_behind() {
        with_gate(|game, spare, heard| {
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            for id in [101, 102, 103] {
                let mut mob = horizon_client::mobs::Mob::new(
                    id,
                    kind.clone(),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                if id != 101 {
                    mob.extra.mount = Some(101);
                }
                game.mobs.push(mob);
            }
            spare.store(102, Ordering::Relaxed);
            game.send_through_portal(101, BlockPos::new(0, 64, 0));
            assert_eq!(game.portals.arrivals.len(), 1);
            assert_eq!(game.mobs.iter().map(|m| m.id).collect::<Vec<_>>(), [102]);
            assert_eq!(game.mobs[0].extra.mount, None);
            assert_eq!(
                heard
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|e| e.0)
                    .collect::<Vec<_>>(),
                [101, 102, 103]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn passenger_callbacks_cannot_revisit_ancestors_or_discarded_siblings() {
        for attack in [1004, 1001, 1002] {
            with_gate(|game, spare, heard| {
                let kind = game.res.mob_types().get("minecraft:camel").unwrap().clone();
                for id in [101, 102, 103] {
                    let mut mob = horizon_client::mobs::Mob::new(
                        id,
                        kind.clone(),
                        Vec3::new(0.5, 64.0, 0.5),
                        0.0,
                    );
                    if id != 101 {
                        mob.extra.mount = Some(101);
                    }
                    game.mobs.push(mob);
                }
                spare.store(attack, Ordering::Relaxed);
                assert!(game.entity_may_travel(101, Dim::Nether, TravelCause::Teleport));
                let ids: Vec<_> = heard.lock().unwrap().iter().map(|e| e.0).collect();
                assert_eq!(
                    ids,
                    if attack == 1001 {
                        vec![101, 102, 103]
                    } else {
                        vec![101, 102]
                    }
                );
                assert!(
                    !(game.mobs[0].extra.mount == Some(102)
                        && game.mobs[1].extra.mount == Some(101))
                );
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn mixed_passengers_follow_boarding_not_connection_order() {
        with_gate(|game, _, heard| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:happy_ghast")
                .unwrap()
                .clone();
            for id in [101, 102] {
                let mut mob = horizon_client::mobs::Mob::new(
                    id,
                    kind.clone(),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                if id == 102 {
                    mob.extra.mount = Some(101);
                    mob.extra.vehicle_order = 20;
                }
                game.mobs.push(mob);
            }
            for (conn, order) in [(12, 30), (13, 10)] {
                game.lan.as_mut().unwrap().hub.update_guest(conn, |g| {
                    g.vehicle = Some(101);
                    g.vehicle_order = order;
                });
            }
            assert!(game.entity_may_travel(101, Dim::Nether, TravelCause::Teleport));
            assert_eq!(
                heard
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|e| e.0)
                    .collect::<Vec<_>>(),
                [101, 13, 102, 12]
            );
        });
    }

    #[test]
    fn portal_transfer_pending_arrival_does_not_save_transient_tnt_immunity() {
        let arrival = Arrival {
            plan: Plan::end_portal(
                Dim::End,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.98,
                0.98,
            ),
            tag: Tag::compound([("id", Tag::String("minecraft:tnt".into()))]),
            tnt_used_portal: true,
            retry_ticks: 0,
            transferred: None,
            ticket: Default::default(),
        };
        assert!(
            !arrival_from_tag(&arrival_tag(&arrival))
                .unwrap()
                .tnt_used_portal
        );
    }

    #[test]
    fn end_portals_lead_to_the_end_spawn_and_back_to_the_world_spawn() {
        let spawn = BlockPos::new(-7, 70, 12);
        for from in [Dim::Overworld, Dim::Nether] {
            let plan = Plan::end_portal(from, Dim::Overworld, spawn, 0.9, 1.4);
            assert_eq!(plan.dim, Dim::End);
            assert_eq!(plan.approximate, BlockPos::new(100, 50, 0));
            assert!(plan.end);
            assert!(plan.end_entry);
        }
        let plan = Plan::end_portal(Dim::End, Dim::Overworld, spawn, 0.25, 0.25);
        assert_eq!(plan.dim, Dim::Overworld);
        assert_eq!(plan.approximate, spawn);
        assert!(!plan.end_entry);
        // Out of the End the destination is the shared spawn's own level.
        let plan = Plan::end_portal(Dim::End, Dim::Nether, spawn, 0.25, 0.25);
        assert_eq!(plan.dim, Dim::Nether);
        assert_eq!(plan.approximate, spawn);
        assert!(!plan.end_entry);
        // A shared spawn in the End is still a departure: the destination
        // is that spawn in the End, but entry-only platform/rotation
        // handling must not apply to it.
        let plan = Plan::end_portal(Dim::End, Dim::End, spawn, 0.25, 0.25);
        assert_eq!(plan.dim, Dim::End);
        assert_eq!(plan.approximate, spawn);
        assert!(plan.end);
        assert!(!plan.end_entry);
    }

    /// `entity_plan` reads the shared spawn's configured level itself:
    /// a Nether (or End) shared spawn must reach the plan, and the default
    /// (no configured level) stays the Overworld.
    #[test]
    #[ignore = "daily"]
    fn an_end_portal_plan_reads_the_shared_spawns_dimension() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            let entry = BlockPos::new(0, 64, 0);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let portal = game
                .pack
                .assets
                .registry
                .default_state("minecraft:end_portal")
                .unwrap();
            game.world.set(entry.x, entry.y, entry.z, portal).unwrap();
            game.dim = Dim::End;
            game.level.world_spawn = Some([-7, 70, 12]);
            let at = Vec3::new(0.5, 64.5, 0.5);
            for (configured, dim, entry_plan) in [
                (Some("minecraft:the_nether"), Dim::Nether, false),
                (Some("minecraft:the_end"), Dim::End, false),
                (None, Dim::Overworld, false),
            ] {
                game.level.world_spawn_dimension = configured.map(str::to_owned);
                let plan = game.entity_plan(entry, at, 0.25, 0.25, false);
                assert_eq!(plan.dim, dim, "configured spawn {configured:?}");
                assert_eq!(plan.approximate, BlockPos::new(-7, 70, 12));
                assert!(plan.end);
                assert_eq!(plan.end_entry, entry_plan);
            }
            // From outside the End the destination is its spawn, as an entry.
            game.dim = Dim::Overworld;
            let plan = game.entity_plan(entry, at, 0.25, 0.25, false);
            assert_eq!(plan.dim, Dim::End);
            assert_eq!(plan.approximate, BlockPos::new(100, 50, 0));
            assert!(plan.end_entry);
        });
    }

    #[test]
    fn the_end_portal_shape_takes_falling_items_and_standing_mobs() {
        let portal = BlockPos::new(0, 100, 3);
        let at = |y| Vec3::new(0.5, y, 3.5);
        let box_at = |pos: Vec3, width: f32, height: f32| {
            let half = f64::from(width) / 2.0;
            Aabb::new(
                Vec3::new(pos.x - half, pos.y, pos.z - half),
                Vec3::new(pos.x + half, pos.y + f64::from(height), pos.z + half),
            )
        };
        // A dropped item falling through the slab, or in it.
        assert!(touches_end_portal_box(
            at(100.6),
            at(100.56),
            box_at(at(100.6), 0.25, 0.25),
            portal
        ));
        // One tick's fall across the whole slab, in it at neither end.
        assert!(touches_end_portal_box(
            at(101.0),
            at(99.9),
            box_at(at(101.0), 0.25, 0.25),
            portal
        ));
        // Resting below the slab (on the floor) or above it.
        assert!(!touches_end_portal_box(
            at(100.0),
            at(100.0),
            box_at(at(100.0), 0.25, 0.25),
            portal
        ));
        assert!(!touches_end_portal_box(
            at(100.8),
            at(100.8),
            box_at(at(100.8), 0.25, 0.25),
            portal
        ));
        // A cow standing in the portal block.
        assert!(touches_end_portal_box(
            at(100.0),
            at(100.0),
            box_at(at(100.0), 0.9, 1.4),
            portal
        ));
        // Beside it.
        let beside = Vec3::new(2.0, 100.0, 3.5);
        assert!(!touches_end_portal_box(
            beside,
            beside,
            box_at(beside, 0.9, 1.4),
            portal
        ));
    }

    #[test]
    fn end_portals_turn_entities_like_their_teleport_transition() {
        // Into the End: facing west, pitch kept.
        assert_eq!(
            end_portal_rotation(true, [-30.0, 20.0], [45.0, 10.0]),
            [90.0, 20.0]
        );
        // Out of it: turned by the world spawn's yaw and pitch, pitch clamped.
        assert_eq!(
            end_portal_rotation(false, [-30.0, 20.0], [45.0, 10.0]),
            [15.0, 30.0]
        );
        assert_eq!(
            end_portal_rotation(false, [0.0, 80.0], [0.0, 30.0]),
            [0.0, 90.0]
        );
    }

    #[test]
    fn legacy_arrivals_keep_explicit_positive_counters_without_type_migration() {
        for old in [None, Some(0), Some(-1), Some(5)] {
            let mut tag = Tag::compound([("id", Tag::String("minecraft:oak_boat".into()))]);
            if let (Some(old), Tag::Compound(fields)) = (old, &mut tag) {
                fields.insert("PortalCooldown".into(), Tag::Int(old));
            }
            preserve_arrival_cooldown(&mut tag);
            let arrival = Arrival {
                transferred: None,
                plan: Plan::end_portal(
                    Dim::Overworld,
                    Dim::Overworld,
                    BlockPos::new(0, 64, 0),
                    1.375,
                    0.5625,
                ),
                tag,
                tnt_used_portal: false,
                retry_ticks: 0,
                ticket: Default::default(),
            };
            let restored = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
            let expected = old.filter(|n| *n > 0).unwrap_or(ENTITY_DELAY);
            assert_eq!(
                restored.tag.get("PortalCooldown"),
                Some(&Tag::Int(expected))
            );
        }
    }

    #[test]
    fn waiting_arrivals_keep_their_end_destination_when_saved() {
        let tag = Tag::compound([("id", Tag::String("minecraft:cow".into()))]);
        for (from, dim) in [(Dim::Overworld, Dim::End), (Dim::End, Dim::Overworld)] {
            let arrival = Arrival {
                tnt_used_portal: false,
                retry_ticks: 0,
                transferred: None,
                ticket: Default::default(),
                plan: Plan::end_portal(from, Dim::Overworld, BlockPos::new(3, 64, -5), 0.9, 1.4),
                tag: tag.clone(),
            };
            let back = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
            assert_eq!(back.plan.dim, dim);
            assert_eq!(back.plan.approximate, arrival.plan.approximate);
            assert!(back.plan.end);
            assert_eq!(back.tag, tag);
        }
        // A departure back into the End (shared spawn there) keeps its
        // non-entry destination when saved.
        let arrival = Arrival {
            tnt_used_portal: false,
            retry_ticks: 0,
            transferred: None,
            ticket: Default::default(),
            plan: Plan::end_portal(Dim::End, Dim::End, BlockPos::new(3, 64, -5), 0.9, 1.4),
            tag: tag.clone(),
        };
        let back = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
        assert_eq!(back.plan.dim, Dim::End);
        assert_eq!(back.plan.approximate, arrival.plan.approximate);
        assert!(back.plan.end);
        assert!(!back.plan.end_entry);
        // Arrivals saved before End portals were Nether portal plans.
        let mut old = arrival_tag(&Arrival {
            tnt_used_portal: false,
            retry_ticks: 0,
            transferred: None,
            ticket: Default::default(),
            plan: Plan::end_portal(
                Dim::End,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.25,
                0.25,
            ),
            tag,
        });
        if let Tag::Compound(c) = &mut old {
            c.remove(&"end".into());
            c.remove(&"end_entry".into());
        }
        assert!(!arrival_from_tag(&old).unwrap().plan.end);
        // An End entry saved before `end_entry` existed defaults back to
        // entry handling at the End's spawn point.
        let mut old_entry = arrival_tag(&Arrival {
            tnt_used_portal: false,
            retry_ticks: 0,
            transferred: None,
            ticket: Default::default(),
            plan: Plan::end_portal(
                Dim::Overworld,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.25,
                0.25,
            ),
            tag: Tag::compound([("id", Tag::String("minecraft:cow".into()))]),
        });
        if let Tag::Compound(c) = &mut old_entry {
            c.remove(&"end_entry".into());
        }
        let restored = arrival_from_tag(&old_entry).unwrap();
        assert!(restored.plan.end);
        assert!(restored.plan.end_entry);
    }

    /// `FallingBlockEntity.forceTickAfterTeleportToDuplicate` gated by `[exploits]
    /// disable_gravity_block_duplication`: when `true`, falling sand that enters an End portal
    /// transfers to the End once and neither drops as an item nor places a block in the source
    /// dimension.
    #[test]
    #[ignore = "daily"]
    fn end_portal_falling_block_respects_disable_gravity_block_duplication() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        let registry = &game.pack.assets.registry;
        let air = registry.default_state("minecraft:air").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let sand = registry.default_state("minecraft:sand").unwrap();
        let end_portal = registry.default_state("minecraft:end_portal").unwrap();

        let drop_sand = |game: &mut Game<'_>, y, start_y, velocity_y| {
            game.portals.level.sections = Default::default();
            game.portals.arrivals.clear();
            game.dropped.clear();
            game.falling.clear();
            let at = Vec3::new(0.5, y, 0.5);
            game.falling.push(Box::new(crate::game::FallingBlock {
                random: crate::game::FallingBlock::initial_random().0,
                on_ground: false,
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                join: Default::default(),
                id: 0,
                state: sand,
                start_pos: BlockPos::new(0, start_y, 0),
                position: at,
                previous: at,
                velocity: Vec3::new(0.0, velocity_y, 0.0),
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: Default::default(),
                saved: None,
                support: Default::default(),
                size_answer: None,
            }));
            game.tick_one_falling(0, &[]).unwrap();
            assert!(game.falling.is_empty());
            assert_eq!(game.portals.arrivals.len(), 1);
            assert_eq!(game.portals.arrivals[0].plan.dim, Dim::End);
        };

        for disable_dupe in [false, true] {
            game.exploits.disable_gravity_block_duplication = disable_dupe;

            // Case 1: sand hits stone directly under an end_portal block (cannot place into
            // end_portal, so vanilla drops a sand item in Overworld AND sends one to the End).
            game.world.set(0, 60, 0, stone).unwrap();
            game.world.set(0, 61, 0, end_portal).unwrap();
            game.world.set(0, 62, 0, air).unwrap();
            drop_sand(&mut game, 61.6, 62, -0.7);
            if !disable_dupe {
                assert_eq!(
                    game.dropped.len(),
                    1,
                    "vanilla End-portal gravity-block drop duplication stays intact when false"
                );
            } else {
                assert!(
                    game.dropped.is_empty(),
                    "no duplicate item should drop in source dimension when disable_gravity_block_duplication = true"
                );
            }

            // Case 2: sand sweeps through end_portal at y=62 and lands in air at y=61 on stone
            // at y=60 (vanilla places a sand block in Overworld AND sends one to the End).
            game.world.set(0, 60, 0, stone).unwrap();
            game.world.set(0, 61, 0, air).unwrap();
            game.world.set(0, 62, 0, end_portal).unwrap();
            drop_sand(&mut game, 62.6, 63, -1.7);
            if !disable_dupe {
                assert_eq!(
                    game.world.block(0, 61, 0),
                    sand,
                    "vanilla End-portal gravity-block placement duplication stays intact when false"
                );
            } else {
                assert_eq!(
                    game.world.block(0, 61, 0),
                    air,
                    "no duplicate block should place in source dimension when disable_gravity_block_duplication = true"
                );
                assert!(game.dropped.is_empty());
            }
        }
    }
}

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

impl Game<'_> {
    /// PortalShape: an obsidian frame around 2..=21 by 3..=21 empty blocks.
    pub(super) fn portal_shape(
        &self,
        start: [i32; 3],
        x_axis: bool,
    ) -> Option<([i32; 3], i32, i32)> {
        let name = |p: [i32; 3]| {
            self.res
                .facts()
                .get(self.world.block(p[0], p[1], p[2]))
                .name
                .clone()
        };
        let empty = |p: [i32; 3]| {
            let n = name(p);
            matches!(
                &*n,
                "minecraft:air"
                    | "minecraft:cave_air"
                    | "minecraft:fire"
                    | "minecraft:soul_fire"
                    | "minecraft:nether_portal"
            )
        };
        let frame = |p: [i32; 3]| &*name(p) == "minecraft:obsidian";
        // findEmptyPortalShape requires numPortalBlocks == 0: a partly
        // filled frame is not a candidate for fire lighting.
        let is_portal = |p: [i32; 3]| &*name(p) == "minecraft:nether_portal";
        let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
        let mut bottom = start;
        let mut n = 0;
        while empty([bottom[0], bottom[1] - 1, bottom[2]]) && n < 21 {
            bottom[1] -= 1;
            n += 1;
        }
        if !frame([bottom[0], bottom[1] - 1, bottom[2]]) {
            return None;
        }
        let mut left = bottom;
        n = 0;
        while empty([left[0] - d[0], left[1], left[2] - d[2]]) && n < 21 {
            left = [left[0] - d[0], left[1], left[2] - d[2]];
            n += 1;
        }
        if !frame([left[0] - d[0], left[1], left[2] - d[2]]) {
            return None;
        }
        let mut width = 0;
        while width <= 21 {
            let p = [left[0] + d[0] * width, left[1], left[2] + d[2] * width];
            if !empty(p) || !frame([p[0], p[1] - 1, p[2]]) {
                break;
            }
            width += 1;
        }
        if !(2..=21).contains(&width)
            || !frame([left[0] + d[0] * width, left[1], left[2] + d[2] * width])
        {
            return None;
        }
        let mut height = 0;
        let mut portal_blocks = 0;
        'rows: while height <= 21 {
            let y = left[1] + height;
            if !frame([left[0] - d[0], y, left[2] - d[2]])
                || !frame([left[0] + d[0] * width, y, left[2] + d[2] * width])
            {
                break;
            }
            for i in 0..width {
                let q = [left[0] + d[0] * i, y, left[2] + d[2] * i];
                if !empty(q) {
                    break 'rows;
                }
                if is_portal(q) {
                    portal_blocks += 1;
                }
            }
            height += 1;
        }
        let top_ok =
            (0..width).all(|i| frame([left[0] + d[0] * i, left[1] + height, left[2] + d[2] * i]));
        ((3..=21).contains(&height) && top_ok && portal_blocks == 0)
            .then_some((left, width, height))
    }
    /// BaseFireBlock.onPlace: lighting fire inside a frame creates a portal,
    /// only in the Overworld and the Nether (`inPortalDimension`).
    pub(super) fn try_light_portal(&mut self, at: [i32; 3]) -> Result<bool> {
        if !matches!(self.dim, Dim::Overworld | Dim::Nether) {
            return Ok(false);
        }
        for x_axis in [true, false] {
            if let Some((origin, width, height)) = self.portal_shape(at, x_axis) {
                let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
                let registry = &self.pack.assets.registry;
                let Some(default) = registry.default_state("minecraft:nether_portal") else {
                    return Ok(false);
                };
                let mut portal = registry.state(default).cloned().ok_or("portal state")?;
                portal
                    .properties
                    .insert("axis".into(), if x_axis { "x" } else { "z" }.into());
                let id = registry.resolve(&portal).unwrap_or(default);
                // PortalShape.createPortalBlocks uses BlockPos.betweenClosed:
                // X varies fastest, then Y, then Z.
                let first = BlockPos::new(origin[0], origin[1], origin[2]);
                let last = BlockPos::new(
                    origin[0] + d[0] * (width - 1),
                    origin[1] + height - 1,
                    origin[2] + d[2] * (width - 1),
                );
                for pos in BlockPos::between_closed(first, last).expect("portal size is bounded") {
                    self.level_set_with_flags(
                        [pos.x, pos.y, pos.z],
                        id,
                        level_flags::UPDATE_CLIENTS | level_flags::UPDATE_KNOWN_SHAPE,
                    )?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
#[path = "tests/nether_portal_stand_tests.rs"]
mod stand_tests;

#[cfg(test)]
#[path = "tests/nether_portal_region_border_tests.rs"]
mod region_border_tests;

#[cfg(test)]
#[path = "nether_portal/mob_rider_tests.rs"]
mod mob_rider_tests;
