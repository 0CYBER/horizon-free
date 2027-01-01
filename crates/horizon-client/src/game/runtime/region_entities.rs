//! Entities that leave their region's ground (docs/hosting.md, "Regions").
//!
//! A region holds the chunks of the sections it owns and the entities that stand in them. An entity that moves
//! into a chunk its region does not hold, and that another region of the level owns (a mob flung by an
//! explosion, a projectile, a pearl, a vehicle with its passengers, a mob a command or a portal put there), is
//! handed to that region at the end of the tick it moved in: it leaves its region's game with what is kept for it
//! (its UUID, saved data, attachments, portal state, the player it targets) as a [`Parcel`], and the owner takes
//! the parcel in as a task at the start of its next tick ([`Game::adopt_parcel`]). An entity in ground no region
//! owns stays where it is: it ticks again once its chunk is held, as vanilla's entities in an unloaded chunk wait
//! for it. The server thread's game does the same for the levels with resident regions, for the entities it holds
//! in ground a region owns.
//!
//! What travels together: a vehicle with its passengers, and a leashed mob or boat with its holder, both go
//! where the root (the bottom vehicle, the lead's holder, a fence knot) stands. A tree with a player in it is
//! left alone: players move between regions by their own hand-off (region_handoff.rs).
//!
//! References to entities that stay behind become UUIDs ([`Far`]): an attack target, a lead's holder, a
//! projectile's owner. The new region resolves each against its own entities, or asks the entity's queue
//! where it is (`region_tasks.rs`): a target out of the mob's follow range or in another level is dropped (vanilla's
//! `TargetGoal.canContinueToUse`), a holder within the lead's reach takes the leashed entity to its region, one beyond it
//! or in another level breaks the lead (`Leashable.tickLeash`).
use super::region_map::RegionId;
use super::regions::Route;
use super::{Dim, Game, Mob};
use horizon_client::fast_hash::{FxHashMap, FxHashSet};
use horizon_client::join_seq::{JoinList, Joined, ResidentList};
use horizon_client::mobs::Who;
use horizon_client::mobs::leash::{Distances, Holder, Pending};
use horizon_core::geometry::Vec3;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Region ticks an arrival may wait for an exit in the region's level before it lands in the region's own ground
/// as it is (`resolve_arrivals`): its exit search reaches ground the region does not hold.
pub(super) const ARRIVAL_STUCK_TICKS: u32 = 200;

/// Server ticks a question about a far entity may wait before it is taken as unanswered.
const FAR_ANSWER_TICKS: u64 = 100;

/// Server ticks between two questions about a target that is still within the mob's follow range in another
/// region.
const FAR_TARGET_RETRY_TICKS: u64 = 20;

type PetReplies = FxHashMap<u32, std::sync::mpsc::Receiver<(u128, Vec3)>>;

/// What a game keeps about entities crossing between regions.
#[derive(Default)]
pub(super) struct Crossing {
    /// Parcels for a level that is not in place: the server thread's game takes them in when it ticks that level.
    pub(super) waiting: Vec<Parcel>,
    /// Parcels sent after a save round this game has not written yet: taken in once it has (region_saves.rs).
    held: Vec<Parcel>,
    /// Mobs whose target is in another region: the target's UUID and the question asked about it.
    targets: FxHashMap<u32, FarRef>,
    /// A server game shares this crossing across level passes, but only the
    /// current level's pets can consume or invalidate their landing checks.
    pets: FxHashMap<Dim, PetReplies>,
    /// Mobs and boats whose lead's holder is in another region: the question asked about the holder.
    leashes: FxHashMap<u32, FarRef>,
    /// Entities that go where another entity stands at the next hand-off (a lead's holder in another region): the
    /// place to route them by.
    follow: FxHashMap<u32, (f64, f64)>,
    /// Players whose portal trip into another level began this tick: handed to the server thread at its end
    /// ([`Game::send_portal_trips`]).
    pub(super) trips: Vec<(u32, super::region_tasks::PortalTrip)>,
    /// Region ticks in a row that arrivals waited for the region's level and none could land.
    pub(super) arrivals_stuck: u32,
    /// Entities handed to other regions and taken in from them, for `/tps`-like reports and the tests.
    pub(super) handed: Arc<AtomicU64>,
    pub(super) adopted: Arc<AtomicU64>,
}

/// A reference to an entity in another region, by UUID, and what was asked about it.
struct FarRef {
    uuid: u128,
    /// The level of the entity that holds the reference: the server thread's game keeps them for every level.
    dim: Dim,
    asked: Option<(std::sync::mpsc::Receiver<Option<FarPlace>>, u64)>,
    /// The server tick after which it is asked again (a target still in range).
    again: u64,
}

/// Where an entity another game holds stands.
#[derive(Clone, Copy, Debug)]
pub(super) struct FarPlace {
    pub dim: Dim,
    pub position: [f64; 3],
    /// Leads measure between the two boxes' centres. Routing and attack range use position.
    center: Vec3,
}

/// What a parcel's entities pointed at that did not travel with them.
#[derive(Clone, Copy, Debug)]
enum Far {
    /// A mob's attack target.
    Target { mob: u32, uuid: u128 },
    /// A mob's or boat's lead holder (now its `leash_pending`).
    Leash { mob: u32, uuid: u128 },
}

/// Entities on their way from one region's game to another's, with what is kept for them.
#[derive(Default)]
pub(super) struct Parcel {
    pub(super) dim: Option<Dim>,
    /// The last save round its sender wrote its entities in (region_saves.rs).
    saved: u64,
    pub(super) mobs: Vec<Mob>,
    dropped: Vec<super::ItemEntity>,
    orbs: Vec<super::ExperienceOrb>,
    projectiles: Vec<horizon_client::projectiles::Projectile>,
    #[expect(
        clippy::vec_box,
        reason = "parcels move already-boxed rows between regions without reallocation"
    )]
    falling: Vec<Box<super::FallingBlock>>,
    armor_stands: Vec<horizon_client::entities::ArmorStand>,
    cushions: Vec<horizon_client::entities::Cushion>,
    others: Vec<super::commands::OtherEntity>,
    general: Vec<super::general::GeneralRow>,
    boats: Vec<super::boats::Boat>,
    carts: Vec<super::minecarts::Minecart>,
    crystals: Vec<super::dragon::Crystal>,
    dragons: Vec<super::dragon::Dragon>,
    breath_clouds: Vec<super::dragon::Breath>,
    tridents: Vec<super::trident::ThrownTrident>,
    rockets: Vec<super::fireworks::Rocket>,
    ominous_spawners: Vec<super::ominous_item_spawner::OminousItemSpawner>,
    tnts: Vec<super::tnt::PrimedTnt>,
    paintings: Vec<horizon_client::entities::Painting>,
    item_frames: Vec<horizon_client::entities::ItemFrame>,
    fangs: Vec<super::fangs::Fangs>,
    memory: Memory,
    far: Vec<Far>,
}

/// What a game remembers of entities by id, outside their own structs.
#[derive(Default)]
struct Memory {
    off_level: Vec<(u32, super::persist::OffLevel)>,
    anon: Vec<(&'static str, Vec3, horizon_core::nbt::Tag)>,
    stored_items: super::save_together::StoredItems,
    attachments: Vec<(u32, horizon_mod_runtime::attachments::Attachments)>,
    uuids: Vec<(u32, [i32; 4])>,
    raw: Vec<(u32, horizon_core::nbt::Tag)>,
    custom: Vec<(u32, std::sync::Arc<horizon_core::nbt::SavedTag>)>,
    passenger_slots: Vec<(u32, Vec<super::persist::PassengerSlot>)>,
    unsaved: Vec<u32>,
    no_physics: Vec<(u32, bool)>,
    forced_meta: Vec<(u32, [u64; 4])>,
    restored: Vec<[i32; 4]>,
    died: Vec<u32>,
    love_cause: Vec<(u32, Option<u32>)>,
    last_hurt_by_player: Vec<(u32, super::combat::PlayerCredit)>,
    lead_killers: Vec<(u32, (u128, Dim))>,
    portal: Vec<(u32, horizon_client::nether_portal::PortalState)>,
    gateway: Vec<(u32, horizon_client::end_gateway::Traveller)>,
    gateway_arrivals: Vec<super::end::GatewayArrival>,
    live: Vec<(u32, String)>,
    mob_players: Vec<(u32, u32)>,
    mob_state: Vec<(u32, (i32, bool, Option<i32>))>,
}

impl Crossing {
    fn take_pet_replies(&mut self, dim: Dim) -> PetReplies {
        self.pets.remove(&dim).unwrap_or_default()
    }

    fn absorb_pet_replies(&mut self, other: &mut Crossing) {
        for (dim, replies) in other.pets.drain() {
            self.pets.entry(dim).or_default().extend(replies);
        }
    }

    /// What a region game that merges into this one, or goes home, kept about crossings.
    pub(super) fn absorb(&mut self, other: &mut Crossing) {
        self.waiting.append(&mut other.waiting);
        self.held.append(&mut other.held);
        self.targets.extend(other.targets.drain());
        self.leashes.extend(other.leashes.drain());
        self.absorb_pet_replies(other);
        self.follow.extend(other.follow.drain());
        self.trips.append(&mut other.trips);
        other.arrivals_stuck = 0;
    }

    /// Whether any crossing parcel is held or waiting in this game.
    pub(super) fn has_parcels(&self) -> bool {
        !self.held.is_empty() || !self.waiting.is_empty()
    }

    /// Drains every held and waiting parcel (for watchdog rescue before forgetting a region game).
    pub(super) fn drain_parcels(&mut self) -> Vec<Parcel> {
        let mut out = std::mem::take(&mut self.held);
        out.append(&mut self.waiting);
        out
    }

    /// Entities currently held in `held` parcels for `dim`.
    pub(super) fn held_entities_in_dim(&self, dim: Dim) -> usize {
        self.held
            .iter()
            .filter(|p| p.dim.is_none_or(|d| d == dim))
            .map(Parcel::len)
            .sum()
    }

    /// Entities currently waiting in `waiting` parcels for `dim`.
    pub(super) fn waiting_entities_in_dim(&self, dim: Dim) -> usize {
        self.waiting
            .iter()
            .filter(|p| p.dim.is_none_or(|d| d == dim))
            .map(Parcel::len)
            .sum()
    }

    /// Bounded human-readable sample entries for parcels still in `held` / `waiting` for `dim`.
    pub(super) fn parcel_samples_in_dim(&self, dim: Dim, out: &mut Vec<String>, limit: usize) {
        for (label, list) in [
            ("held-parcel", &self.held),
            ("waiting-parcel", &self.waiting),
        ] {
            for p in list.iter().filter(|p| p.dim.is_none_or(|d| d == dim)) {
                p.push_samples(label, out, limit);
                if out.len() >= limit {
                    return;
                }
            }
        }
    }
}

impl Crossing {
    /// Whether no reference to an entity in another region is waiting.
    #[cfg(test)]
    pub(super) fn leashes_and_targets_are_empty(&self) -> bool {
        self.targets.is_empty() && self.leashes.is_empty() && self.follow.is_empty()
    }
}

impl Parcel {
    /// How many entities it carries.
    pub(super) fn len(&self) -> usize {
        self.mobs.len()
            + self.dropped.len()
            + self.orbs.len()
            + self.projectiles.len()
            + self.falling.len()
            + self.armor_stands.len()
            + self.cushions.len()
            + self.others.len()
            + self.general.len()
            + self.boats.len()
            + self.carts.len()
            + self.crystals.len()
            + self.dragons.len()
            + self.breath_clouds.len()
            + self.tridents.len()
            + self.rockets.len()
            + self.ominous_spawners.len()
            + self.tnts.len()
            + self.paintings.len()
            + self.item_frames.len()
            + self.fangs.len()
            + self
                .memory
                .gateway_arrivals
                .iter()
                .filter(|a| a.pearl_id().is_some())
                .count()
    }

    /// The ids of every entity it carries.
    fn ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.mobs.iter().map(|m| m.id).collect();
        ids.extend(self.dropped.iter().map(|d| d.id));
        ids.extend(self.orbs.iter().map(|o| o.id));
        ids.extend(self.projectiles.iter().map(|p| p.id));
        ids.extend(self.falling.iter().map(|f| f.id));
        ids.extend(self.armor_stands.iter().map(|s| s.id));
        ids.extend(self.cushions.iter().map(|c| c.id));
        ids.extend(self.others.iter().map(|o| o.id));
        ids.extend(self.general.iter().map(|g| g.id));
        ids.extend(self.boats.iter().map(|b| b.id));
        ids.extend(self.carts.iter().map(|c| c.id));
        ids.extend(self.crystals.iter().map(|c| c.id));
        ids.extend(self.dragons.iter().flat_map(|d| d.entity_ids()));
        ids.extend(self.breath_clouds.iter().map(|b| b.id));
        ids.extend(self.tridents.iter().map(|t| t.id));
        ids.extend(self.rockets.iter().map(|r| r.id));
        ids.extend(self.ominous_spawners.iter().map(|o| o.id));
        ids.extend(self.tnts.iter().map(|t| t.id));
        ids.extend(self.paintings.iter().map(|p| p.id));
        ids.extend(self.item_frames.iter().map(|f| f.id));
        ids.extend(self.fangs.iter().map(|f| f.id));
        ids.extend(
            self.memory
                .gateway_arrivals
                .iter()
                .filter_map(|a| a.pearl_id()),
        );
        ids
    }

    #[cfg(test)]
    pub(super) fn memory_has_gateway_arrival_for_test(&self, id: u32) -> bool {
        self.memory
            .gateway_arrivals
            .iter()
            .any(|a| a.live_id() == Some(id))
    }

    #[cfg(test)]
    pub(super) fn has_dropped_for_test(&self, id: u32) -> bool {
        self.dropped.iter().any(|d| d.id == id)
    }

    /// The earliest `JoinSeq` among entities in this parcel that are not already live in `live`.
    /// Used on adoption to rewind `dest.persist.joined_seq` below any unannounced entity whose
    /// `join_seq` was already overtaken by the process-global `JoinSeq::latest()` in the receiver.
    fn unannounced_min_join_seq(
        &self,
        live: &[(u32, String, bool)],
    ) -> Option<horizon_client::join_seq::JoinSeq> {
        let mut min: Option<horizon_client::join_seq::JoinSeq> = None;
        let mut consider = |id: u32, seq: horizon_client::join_seq::JoinSeq| {
            if !seq.is_joined() {
                return;
            }
            if id != 0 && live.binary_search_by_key(&id, |e| e.0).is_ok() {
                return;
            }
            min = Some(min.map_or(seq, |prev| prev.min(seq)));
        };
        for m in &self.mobs {
            consider(m.id, m.join_seq());
        }
        for d in &self.dropped {
            consider(d.id, d.join_seq());
        }
        for o in &self.orbs {
            consider(o.id, o.join_seq());
        }
        for p in &self.projectiles {
            consider(p.id, p.join_seq());
        }
        for f in &self.falling {
            consider(f.id, f.join_seq());
        }
        for s in &self.armor_stands {
            consider(s.id, s.join_seq());
        }
        for c in &self.cushions {
            consider(c.id, c.join_seq());
        }
        for o in &self.others {
            consider(o.id, o.join_seq());
        }
        for g in &self.general {
            consider(g.id, g.join_seq());
        }
        for b in &self.boats {
            consider(b.id, b.join_seq());
        }
        for c in &self.carts {
            consider(c.id, c.join_seq());
        }
        for c in &self.crystals {
            consider(c.id, c.join_seq());
        }
        for d in &self.dragons {
            consider(d.id, d.join_seq());
        }
        for b in &self.breath_clouds {
            consider(b.id, b.join_seq());
        }
        for t in &self.tridents {
            consider(t.id, t.join_seq());
        }
        for r in &self.rockets {
            consider(r.id, r.join_seq());
        }
        for o in &self.ominous_spawners {
            consider(o.id, o.join_seq());
        }
        for t in &self.tnts {
            consider(t.id, t.join_seq());
        }
        min
    }

    /// Appends up to `limit` total diagnostic strings describing entities inside this parcel.
    fn push_samples(&self, label: &str, out: &mut Vec<String>, limit: usize) {
        let mut push = |kind: &str, id: u32, x: f64, y: f64, z: f64| {
            if out.len() < limit {
                let cx = (x.floor() as i32) >> 4;
                let cz = (z.floor() as i32) >> 4;
                out.push(format!(
                    "{label}:{kind} #{id} at ({x:.1},{y:.1},{z:.1}) chunk=({cx},{cz}) saved_round={}",
                    self.saved
                ));
            }
        };
        for m in &self.mobs {
            push(&m.kind.id, m.id, m.position.x, m.position.y, m.position.z);
        }
        for d in &self.dropped {
            push(
                "minecraft:item",
                d.id,
                d.position.x,
                d.position.y,
                d.position.z,
            );
        }
        for o in &self.orbs {
            push(
                "minecraft:experience_orb",
                o.id,
                o.position.x,
                o.position.y,
                o.position.z,
            );
        }
        for p in &self.projectiles {
            push(p.kind.id(), p.id, p.position.x, p.position.y, p.position.z);
        }
        for f in &self.falling {
            push(
                "minecraft:falling_block",
                f.id,
                f.position.x,
                f.position.y,
                f.position.z,
            );
        }
        for s in &self.armor_stands {
            push(
                "minecraft:armor_stand",
                s.id,
                s.position.x,
                s.position.y,
                s.position.z,
            );
        }
        for c in &self.cushions {
            push("cushion", c.id, c.position.x, c.position.y, c.position.z);
        }
        for o in &self.others {
            push(&o.kind, o.id, o.position.x, o.position.y, o.position.z);
        }
        for b in &self.boats {
            push("boat", b.id, b.position.x, b.position.y, b.position.z);
        }
        for c in &self.carts {
            push("minecart", c.id, c.position.x, c.position.y, c.position.z);
        }
        for c in &self.crystals {
            push(
                "minecraft:end_crystal",
                c.id,
                c.position.x,
                c.position.y,
                c.position.z,
            );
        }
        for d in &self.dragons {
            push(
                "minecraft:ender_dragon",
                d.id,
                d.position.x,
                d.position.y,
                d.position.z,
            );
        }
        for b in &self.breath_clouds {
            push(
                "minecraft:area_effect_cloud",
                b.id,
                b.at[0],
                b.at[1],
                b.at[2],
            );
        }
        for t in &self.tridents {
            push(
                "minecraft:trident",
                t.id,
                t.position.x,
                t.position.y,
                t.position.z,
            );
        }
        for r in &self.rockets {
            push(
                "minecraft:firework_rocket",
                r.id,
                r.position.x,
                r.position.y,
                r.position.z,
            );
        }
        for o in &self.ominous_spawners {
            push(
                "minecraft:ominous_item_spawner",
                o.id,
                o.position[0],
                o.position[1],
                o.position[2],
            );
        }
        for t in &self.tnts {
            push(
                "minecraft:tnt",
                t.id,
                t.position.x,
                t.position.y,
                t.position.z,
            );
        }
    }
}

/// Where entities that left a region's ground go: the region that owns the chunk they stand in, one parcel per
/// region, in the order they are first met.
struct Strays<'a> {
    /// Whether the game that hands them holds a chunk: what stands in one it holds stays.
    held: &'a dyn Fn((i32, i32)) -> bool,
    /// The other region that owns a chunk, if any.
    owner: &'a dyn Fn((i32, i32)) -> Option<RegionId>,
    dests: RefCell<Vec<RegionId>>,
}

impl Route for Strays<'_> {
    fn parts(&self) -> usize {
        self.dests.borrow().len()
    }

    fn of_block(&self, x: f64, z: f64) -> Option<usize> {
        let chunk = ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
        if (self.held)(chunk) {
            return None;
        }
        let owner = (self.owner)(chunk)?;
        let mut dests = self.dests.borrow_mut();
        Some(match dests.iter().position(|&r| r == owner) {
            Some(k) => k,
            None => {
                dests.push(owner);
                dests.len() - 1
            }
        })
    }
}

/// The items of `list` that `at` routes somewhere (None: they stay), taken out in list order with their parcel.
fn take_from<T: Joined, const DIRECT: bool>(
    list: &mut JoinList<T, DIRECT>,
    route: &Strays<'_>,
    at: impl Fn(&T) -> Option<(f64, f64)>,
) -> Vec<(usize, T)> {
    let mut places = Vec::new();
    let taken = list.extract_if(
        |item| match at(item).and_then(|(x, z)| route.of_block(x, z)) {
            Some(r) => {
                places.push(r);
                true
            }
            None => false,
        },
    );
    places.into_iter().zip(taken).collect()
}

fn take_by_id<T: Joined, const DIRECT: bool>(
    list: &mut JoinList<T, DIRECT>,
    dest_of: &FxHashMap<u32, usize>,
    id_of: impl Fn(&T) -> u32,
) -> Vec<(usize, T)> {
    let mut places = Vec::new();
    let taken = list.extract_if(|item| match dest_of.get(&id_of(item)).copied() {
        Some(r) => {
            places.push(r);
            true
        }
        None => false,
    });
    places.into_iter().zip(taken).collect()
}

fn take_resident<T: Joined>(
    list: &mut ResidentList<T>,
    route: &Strays<'_>,
    at: impl Fn(&T) -> Option<(f64, f64)>,
) -> Vec<(usize, T)> {
    let mut places = Vec::new();
    let taken = list.extract_if(
        |item| match at(item).and_then(|(x, z)| route.of_block(x, z)) {
            Some(r) => {
                places.push(r);
                true
            }
            None => false,
        },
    );
    places.into_iter().zip(taken).collect()
}

fn v3(p: &horizon_core::geometry::Vec3) -> Option<(f64, f64)> {
    Some((p.x, p.z))
}

fn a3(p: &[f64; 3]) -> Option<(f64, f64)> {
    Some((p[0], p[2]))
}

impl Game<'_> {
    /// What the players ride, and what that rides in turn.
    fn player_vehicles(&self) -> FxHashSet<u32> {
        let mut vehicles: FxHashSet<u32> = self
            .lan
            .as_ref()
            .map(|h| h.hub.guests.iter().filter_map(|g| g.vehicle).collect())
            .unwrap_or_default();
        for mut id in vehicles.iter().copied().collect::<Vec<_>>() {
            while let Some(below) = self.passenger_vehicle(id)
                && vehicles.insert(below)
            {
                id = below;
            }
        }
        vehicles
    }

    /// Route a mob or boat by its root (bottom vehicle, lead holder or fence knot).
    /// A tree with a player stays here. Unlinked entities go by their own place.
    fn mob_anchors(&self, pinned_gateway: &FxHashSet<u32>) -> FxHashMap<u32, Option<(f64, f64)>> {
        let mut out = FxHashMap::default();
        let mut ridden = self.player_vehicles();
        // Entities waiting on a locally-owned End gateway arrival stay pinned here until their
        // exit chunk loads and resolves, rather than bouncing back to their source region.
        ridden.extend(pinned_gateway.iter().copied());
        let linked: Vec<_> = self
            .mobs
            .iter()
            .filter(|m| {
                m.extra.mount.is_some()
                    || m.extra.leash.is_some()
                    || m.extra.rider.is_some()
                    || ridden.contains(&m.id)
            })
            .map(|m| m.id)
            .chain(
                self.boats
                    .iter()
                    .filter(|b| b.leash.is_some())
                    .map(|b| b.id),
            )
            .collect();
        if linked.is_empty() && self.regions.crossing.follow.is_empty() {
            return out;
        }
        let all: FxHashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
        let boats: FxHashMap<_, _> = self.boats.iter().map(|b| (b.id, b)).collect();
        let vehicle_at = |id: u32| -> Option<(f64, f64)> {
            self.carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.position.x, c.position.z))
                .or_else(|| self.general_row(id).and_then(|row| v3(&row.position)))
        };
        for id in linked {
            let mut at = None;
            let mut pinned = false;
            let mut cur = id;
            let mut seen = FxHashSet::default();
            loop {
                if !seen.insert(cur) {
                    break;
                }
                if ridden.contains(&cur) {
                    pinned = true;
                    break;
                }
                if let Some(&p) = self.regions.crossing.follow.get(&cur) {
                    at = Some(p);
                    break;
                }
                let (holder, player) = if let Some(&i) = all.get(&cur) {
                    let m = &self.mobs[i];
                    at = v3(&m.position);
                    if let Some(v) = m.extra.mount {
                        cur = v;
                        continue;
                    }
                    (m.extra.leash, m.extra.leash_player)
                } else if let Some(b) = boats.get(&cur) {
                    at = v3(&b.position);
                    (b.leash, b.leash_player)
                } else {
                    at = vehicle_at(cur).or(at);
                    break;
                };
                match holder {
                    Some(Holder::Mob(h)) | Some(Holder::Boat(h)) => cur = h,
                    Some(Holder::Knot(p)) => {
                        at = Some((f64::from(p[0]) + 0.5, f64::from(p[2]) + 0.5));
                        break;
                    }
                    Some(Holder::Player) => {
                        // The holder is a player of this game: the entity stays with them.
                        let held_here = player.is_some_and(|u| {
                            self.lan.as_ref().is_some_and(|h| {
                                h.hub.guests.iter().any(|g| {
                                    horizon_client::lan::playerdata::uuid_ints(g.uuid) == u
                                })
                            })
                        });
                        pinned |= held_here;
                        break;
                    }
                    None => break,
                }
            }
            // A mob something else rides goes with its root, which is where the rider's anchor leads.
            out.insert(id, if pinned { None } else { at });
        }
        for (&id, &p) in &self.regions.crossing.follow {
            out.entry(id).or_insert(Some(p));
        }
        out
    }

    /// Check a landing on the owner's thread. The pet stays here until a safe
    /// position is available, then travels in the ordinary stray parcel.
    fn follow_remote_owners(&mut self, owner: &dyn Fn((i32, i32)) -> Option<RegionId>) {
        use horizon_client::lan::playerdata::ints_uuid;
        use horizon_client::mobs::tame::{PetTeleport, mobile_pet_owner, teleport_offsets};
        use std::sync::mpsc::{TryRecvError, channel};

        let Some(host) = &self.lan else { return };
        let dim = self.dim;
        let ticking = self.entity_ticking_area();
        let mut roster = None;
        let mut pending = self.regions.crossing.take_pet_replies(dim);
        for i in 0..self.mobs.len() {
            let m = &self.mobs[i];
            if !m.extra.tame {
                continue;
            }
            let id = m.id;
            let reply = pending.remove(&id);
            if reply.is_none() && !m.age.is_multiple_of(10) {
                continue;
            }
            let Some(uuid) = mobile_pet_owner(m).map(ints_uuid) else {
                continue;
            };
            let (x, z) = (m.position.x.floor() as i32, m.position.z.floor() as i32);
            if !self.world.loaded(x, z) || !ticking(x, z) {
                continue;
            }
            let others = roster.get_or_insert_with(|| host.hub.roster_others_list());
            let Some(place) = others
                .iter()
                .find(|e| e.uuid == uuid)
                .and_then(|e| e.place.as_ref())
            else {
                continue;
            };
            if Dim::from_id(&place.dimension) != dim
                || place.game_mode == 3
                || place.health <= 0.0
                || distance_sq(m.position, place.position) < 144.0
            {
                continue;
            }
            if let Some(rx) = reply {
                // Ignore stale answers if ownership changed, the player moved away
                // from the landing area, or the destination region went home.
                match rx.try_recv() {
                    Ok((who, to))
                        if who == uuid
                            && distance_sq(to, place.position) < 36.0
                            && owner(((to.x.floor() as i32) >> 4, (to.z.floor() as i32) >> 4))
                                .is_some() =>
                    {
                        self.mobs.update(i, |m| {
                            horizon_client::mobs::living::teleports::snap_to(m, to);
                            m.nav_stop();
                        });
                    }
                    Err(TryRecvError::Empty) => {
                        self.regions
                            .crossing
                            .pets
                            .entry(dim)
                            .or_default()
                            .insert(id, rx);
                    }
                    _ => {}
                }
                continue;
            }
            let pet = PetTeleport::new(m);
            let attempts = self
                .mobs
                .update(i, |m| teleport_offsets(m).collect::<Vec<_>>());
            let (tx, rx) = channel();
            self.regions
                .crossing
                .pets
                .entry(dim)
                .or_default()
                .insert(id, rx);
            self.regions.tasks.entity(
                uuid,
                move |game| {
                    if game.dim != dim {
                        return;
                    }
                    let Some(host) = &game.lan else { return };
                    let Some(g) =
                        host.hub.guests.iter().find(|g| {
                            g.uuid == uuid && host.hub.here(g) && !g.dead && !g.spectator()
                        })
                    else {
                        return;
                    };
                    let [x, y, z] = g.position;
                    let w = game.mob_world_base_without_teams(&[]);
                    if let Some(to) = pet.landing(&w, Vec3::new(x, y, z), attempts) {
                        let _ = tx.send((uuid, to));
                    }
                },
                None,
                self.regions.abandoned.as_deref(),
            );
        }
    }

    /// All games have parked. A vehicle the player takes on leaving has
    /// to stay with that player until the player file has been written.
    pub(super) fn stop_handover(
        &mut self,
        workers: &mut [&mut Game<'static>],
        shared: &super::regions::SetShared,
    ) {
        let mut columns = FxHashMap::default();
        let mut prepare = |game: &mut Game<'_>, index: usize| {
            game.adopt_parcels_for_terminal_write();
            game.spawn_loaded_entities();
            game.sweep_removals_before_save();
            game.unique_entity_uuids();
            game.keep_terminal_references();
            for &key in game.world.chunks.keys() {
                columns.insert(key, index);
            }
        };
        prepare(self, 0);
        for (index, w) in workers.iter_mut().enumerate() {
            prepare(w, index + 1);
        }

        // Unclaimed columns stay with each source. Terminal writes flush in
        // order, so each merge sees the preceding writer's stored record.
        // Respect the same fence as chunk_owned_by_other_region.
        // The resident set is out of the server while the workers are parked.
        let owners: FxHashMap<_, _> = workers
            .iter()
            .enumerate()
            .filter_map(|(i, w)| w.regions.link.as_ref().map(|link| (link.id, i + 1)))
            .collect();
        let lent = self.streaming.lent.clone();
        let have_worker = !workers.is_empty();
        let writer = |key, source| {
            if let Some(owner) = shared.map.owner_of_chunk(key) {
                owners
                    .get(&owner.id)
                    .copied()
                    .or_else(|| shared.server_holds(key).then_some(0))
            } else if source == 0
                && lent.as_ref().is_some_and(|l| l.contains(&key))
                && !shared.server_holds(key)
            {
                // No worker claims the section, so any parked worker can merge it.
                have_worker.then_some(1)
            } else {
                Some(source)
            }
        };
        let mut moving = Vec::new();
        loop {
            let mut present = FxHashSet::default();
            let mut plans = Vec::new();
            let mut register = |game: &mut Game<'_>, index: usize| {
                game.with_save_index(|game| {
                    let ridden: FxHashSet<_> = game
                        .lan
                        .as_ref()
                        .into_iter()
                        .flat_map(|h| {
                            game.ridden_by_others(&h.hub.guests, game.dim.id(), None, true)
                        })
                        .map(|id| game.save_root(id))
                        .collect();
                    let mut plan = Vec::new();
                    // The root decides whether and where the whole tree saves.
                    // Its passengers need neither a chunk save of their own nor residency.
                    let inventory = game.collect_save_entity_inventory();
                    let saveable: FxHashMap<_, _> = inventory
                        .iter()
                        .filter(|e| e.saveable)
                        .map(|e| (e.id, e))
                        .collect();
                    for id in inventory
                        .iter()
                        .map(|e| e.id)
                        .chain(game.persist.off_level.keys().copied())
                    {
                        let vehicle = game.save_root(id);
                        let Some(entity) = saveable.get(&vehicle) else {
                            continue;
                        };
                        let key = game.world.chunks.canonical(entity.chunk);
                        let Some(to) = columns.get(&key).copied().or_else(|| writer(key, index))
                        else {
                            log::error!(
                                "regions: no writer at stop for {} {} in unloaded chunk {:?} of {}",
                                entity.kind,
                                vehicle,
                                key,
                                game.dim.id()
                            );
                            continue;
                        };
                        let uuid = game.persist.uuids.get(&id).copied();
                        if to == index || ridden.contains(&vehicle) {
                            if let Some(uuid) = uuid {
                                present.insert((to, uuid));
                            }
                        } else {
                            plan.push((id, uuid, to));
                        }
                    }
                    plans.push(plan);
                });
            };
            register(self, 0);
            for (index, w) in workers.iter_mut().enumerate() {
                register(w, index + 1);
            }

            // Reject before moving anything. A detached rider may now be
            // rooted in another column, so build a fresh inventory on conflict.
            let mut routes = Vec::new();
            for plan in plans {
                let mut dest = FxHashMap::default();
                let mut rejected = FxHashMap::default();
                for (id, uuid, to) in plan {
                    if let Some(uuid) = uuid
                        && !present.insert((to, uuid))
                    {
                        log::warn!("regions: the destination already has UUID {uuid:?} at stop");
                        rejected.insert(id, to);
                    } else {
                        dest.insert(id, to);
                    }
                }
                routes.push((dest, rejected));
            }
            let mut removed = false;
            let mut unresolved = false;
            for (index, (_, conflicts)) in routes.iter().enumerate() {
                if conflicts.is_empty() {
                    continue;
                }
                let count = if index == 0 {
                    self.take_terminal_trees(conflicts, None)
                } else {
                    workers[index - 1].take_terminal_trees(conflicts, None)
                };
                removed |= count != 0;
                unresolved |= count != conflicts.len();
            }
            if removed {
                continue;
            }
            if unresolved {
                log::warn!(
                    "regions: leaving conflicting entities that could not be taken in their original game"
                );
            }
            for (index, (dest, _)) in routes.iter().enumerate() {
                if !dest.is_empty() {
                    if index == 0 {
                        self.take_terminal_trees(dest, Some(&mut moving));
                    } else {
                        workers[index - 1].take_terminal_trees(dest, Some(&mut moving));
                    }
                }
            }
            break;
        }
        for (index, parcel) in moving {
            if index == 0 {
                self.adopt_parcel_now(parcel);
            } else {
                workers[index - 1].adopt_parcel_now(parcel);
            }
        }
    }

    /// Either end can move. Resolve both while the original game still
    /// knows the UUIDs, including those of holders that will be rejected.
    fn keep_terminal_references(&mut self) {
        self.keep_terminal_mob_references();
        for i in 0..self.creatures.projectiles.len() {
            let owner = self.projectile_owner_uuid(i);
            let p = &self.creatures.projectiles[i];
            let mut target = p.target_uuid;
            if target.is_none()
                && let horizon_client::projectiles::ProjectileKind::ShulkerBullet {
                    target: Some(who),
                    ..
                } = &p.kind
            {
                target = self.save_who_uuid(*who);
            }
            self.creatures.projectiles.update(i, |p| {
                p.owner_uuid = owner;
                p.target_uuid = target;
            });
        }
        for i in 0..self.tnts.len() {
            let t = &self.tnts[i];
            if t.primer.is_none()
                && let Some(uuid) = self.tnt_owner_uuid(t.owner, t.guest)
            {
                self.tnts.update(i, |t| {
                    t.primer = Some(horizon_client::lan::playerdata::ints_uuid(uuid))
                });
            }
        }
        self.fangs.list.for_each_mut(|f| {
            f.owner_uuid = self.persist.uuid_of(f.owner).or(f.owner_uuid);
        });
        for i in 0..self.mobs.len() {
            if let Some(Holder::Mob(id) | Holder::Boat(id)) = self.mobs[i].extra.leash {
                let uuid = self.uuid_for(id);
                let mob = &mut self.mobs[i];
                mob.extra.leash = None;
                mob.extra.leash_pending = Some(Pending::Uuid(uuid));
            }
        }
        for i in 0..self.boats.len() {
            if let Some(Holder::Mob(id) | Holder::Boat(id)) = self.boats[i].leash {
                let uuid = self.uuid_for(id);
                self.boats.update(i, |boat| {
                    boat.leash = None;
                    boat.leash_pending = Some(Pending::Uuid(uuid));
                });
            }
        }
    }

    fn take_terminal_trees(
        &mut self,
        dest: &FxHashMap<u32, usize>,
        moving: Option<&mut Vec<(usize, Parcel)>>,
    ) -> usize {
        let mut rejected = FxHashSet::default();
        let mut parcels: FxHashMap<usize, Parcel> = FxHashMap::default();
        if !self.persist.off_level.is_empty() {
            // Recover a retained rider before deleting the vehicle's slots.
            // The next pass routes it by its own position.
            if moving.is_none() {
                let detached: Vec<_> = self.with_save_index(|game| {
                    game.persist
                        .off_level
                        .keys()
                        .copied()
                        .filter(|id| {
                            !dest.contains_key(id)
                                && game
                                    .passenger_object_vehicle(*id)
                                    .is_some_and(|v| dest.contains_key(&v))
                        })
                        .collect()
                });
                for id in detached {
                    use super::persist::OffLevel;
                    match self.persist.off_level.remove(&id).unwrap() {
                        OffLevel::Mob(mut mob) => {
                            mob.extra.mount = None;
                            self.mobs.push(mob);
                        }
                        OffLevel::Boat(boat) => self.boats.push(boat),
                        OffLevel::Cart(cart) => self.carts.push(cart),
                    }
                }
            }
            for (id, object) in self
                .persist
                .off_level
                .extract_if(|id, _| dest.contains_key(id))
            {
                if moving.is_none() {
                    rejected.insert(id);
                } else {
                    parcels
                        .entry(dest[&id])
                        .or_default()
                        .memory
                        .off_level
                        .push((id, object));
                }
            }
        }
        macro_rules! take {
            ($list:ident) => {
                take!($list, self.$list)
            };
            ($field:ident, $list:expr) => {
                for item in $list.extract_if(|item| dest.contains_key(&item.id)) {
                    if moving.is_none() {
                        rejected.insert(item.id);
                    } else {
                        parcels.entry(dest[&item.id]).or_default().$field.push(item);
                    }
                }
            };
        }
        take!(mobs);
        take!(dropped);
        take!(orbs);
        take!(projectiles, self.creatures.projectiles);
        take!(falling);
        take!(armor_stands);
        take!(cushions);
        take!(others);
        take!(general, self.resident_entities.general.rows);
        take!(boats);
        take!(carts);
        take!(crystals);
        take!(dragons, self.dragon);
        take!(breath_clouds);
        take!(tridents);
        take!(rockets);
        take!(ominous_spawners);
        take!(tnts);
        take!(paintings);
        take!(item_frames);
        take!(fangs, self.fangs.list);
        // The holder keeps its own entity. A passenger whose parent
        // was rejected travels as a root, retaining any riders of its own.
        if !rejected.is_empty() {
            for mob in self.mobs.iter_mut() {
                if mob.extra.mount.is_some_and(|id| rejected.contains(&id)) {
                    mob.extra.mount = None;
                }
            }
            for stand in self.armor_stands.iter_mut() {
                if stand.vehicle.is_some_and(|id| rejected.contains(&id)) {
                    stand.vehicle = None;
                }
            }
            for row in self.resident_entities.general.rows.iter_mut() {
                if row.mount.is_some_and(|id| rejected.contains(&id)) {
                    row.mount = None;
                }
            }
            for &id in &rejected {
                self.unlink_passenger(id);
                self.persist.passenger_slots.remove(&id);
                self.forget_entity(id);
            }
        }
        if let Some(moving) = moving {
            for parcel in parcels.values_mut() {
                self.pack_memory(parcel);
            }
            moving.extend(parcels);
        }
        self.bind_lan_residents();
        rejected.len()
    }

    /// Takes out of this game every entity that stands in a chunk it does not hold and another region (`owner`)
    /// owns, one parcel per region. `held` is this game's own chunks.
    fn take_strays(
        &mut self,
        owner: &dyn Fn((i32, i32)) -> Option<RegionId>,
    ) -> Vec<(RegionId, Parcel)> {
        self.follow_remote_owners(owner);
        let gateway_waiting: FxHashSet<u32> = self
            .end
            .travel
            .arrivals
            .iter()
            .filter(|a| owner(a.target_chunk()).is_none())
            .filter_map(|a| a.live_id())
            .collect();
        let anchors = self.mob_anchors(&gateway_waiting);
        // The UUIDs of the mobs other mobs target, read while they are here: a target that leaves is its UUID.
        let mut targeted: Vec<u32> = self
            .mobs
            .iter()
            .filter_map(|m| match m.ai.target {
                Some(Who::Mob(t)) => Some(t),
                _ => None,
            })
            .collect();
        targeted.sort_unstable();
        targeted.dedup();
        let here: FxHashSet<u32> = if targeted.is_empty() {
            FxHashSet::default()
        } else {
            self.mobs.iter().map(|m| m.id).collect()
        };
        let targeted: FxHashMap<u32, [i32; 4]> = targeted
            .into_iter()
            .filter(|t| here.contains(t))
            .map(|t| (t, self.uuid_for(t)))
            .collect();
        let pinned_vehicles = self.player_vehicles();
        // The End fight's own dragon goes with the fight.
        let fight_dragon = self.fight_dragon_id();
        let chunks = &self.world.chunks;
        let held = |c: (i32, i32)| chunks.contains_key(&c);
        let route = Strays {
            held: &held,
            owner,
            dests: RefCell::new(Vec::new()),
        };
        // A vehicle with a player aboard waits for them to go.
        let aboard =
            |id: u32, place: Option<(f64, f64)>| place.filter(|_| !pinned_vehicles.contains(&id));
        // Mobs, boats and their passengers go by the root's place.
        let mobs = take_from(&mut self.mobs, &route, |m| {
            if gateway_waiting.contains(&m.id) {
                return None;
            }
            match anchors.get(&m.id) {
                Some(at) => *at,
                None => v3(&m.position),
            }
        });
        let dropped = take_from(&mut self.dropped, &route, |d| {
            (!pinned_vehicles.contains(&d.id) && !gateway_waiting.contains(&d.id))
                .then_some(())
                .and_then(|()| v3(&d.position))
        });
        let orbs = take_from(&mut self.orbs, &route, |o| aboard(o.id, v3(&o.position)));
        let projectiles = take_from(&mut self.creatures.projectiles, &route, |p| {
            aboard(p.id, v3(&p.position))
        });
        // A pearl's ticket goes where the pearl goes: the game that takes it in places its own.
        self.tickets
            .retain_ender_pearls(|c| held(c) || owner(c).is_none());
        let falling = take_from(&mut self.falling, &route, |f| aboard(f.id, v3(&f.position)));
        let armor_stands = take_from(&mut self.armor_stands, &route, |s| v3(&s.position));
        let cushions = take_from(&mut self.cushions, &route, |c| {
            aboard(c.id, v3(&c.position))
        });
        let others = take_resident(&mut self.others, &route, |o| v3(&o.position));
        let general = take_from(&mut self.resident_entities.general.rows, &route, |g| {
            (!pinned_vehicles.contains(&g.id))
                .then_some(())
                .and_then(|()| v3(&g.position))
        });
        let boats = take_from(&mut self.boats, &route, |b| {
            if pinned_vehicles.contains(&b.id) || gateway_waiting.contains(&b.id) {
                return None;
            }
            anchors
                .get(&b.id)
                .copied()
                .unwrap_or_else(|| v3(&b.position))
        });
        let carts = take_from(&mut self.carts, &route, |c| {
            (!pinned_vehicles.contains(&c.id) && !gateway_waiting.contains(&c.id))
                .then_some(())
                .and_then(|()| v3(&c.position))
        });
        let crystals = take_from(&mut self.crystals, &route, |c| {
            aboard(c.id, v3(&c.position))
        });
        let mut places = Vec::new();
        let dragons = self.dragon.extract_if(|d| {
            if Some(d.id) == fight_dragon || pinned_vehicles.contains(&d.id) {
                return false;
            }
            let place = route.of_block(d.position.x, d.position.z);
            places.extend(place);
            place.is_some()
        });
        let dragons: Vec<_> = places.into_iter().zip(dragons).collect();
        let breath_clouds =
            take_resident(&mut self.breath_clouds, &route, |b| aboard(b.id, a3(&b.at)));
        let tridents = take_from(&mut self.tridents, &route, |t| {
            aboard(t.id, v3(&t.position))
        });
        let rockets = take_from(&mut self.rockets, &route, |r| aboard(r.id, v3(&r.position)));
        let ominous_spawners =
            take_resident(&mut self.ominous_spawners, &route, |o| a3(&o.position));
        let tnts = take_from(&mut self.tnts, &route, |t| aboard(t.id, v3(&t.position)));
        let dests = route.dests.into_inner();
        if dests.is_empty() {
            return Vec::new();
        }
        let mut parcels: Vec<Parcel> = dests
            .iter()
            .map(|_| Parcel {
                dim: Some(self.dim),
                saved: self.save_round_written(),
                ..Parcel::default()
            })
            .collect();
        macro_rules! sort {
            ($list:ident) => {
                for (r, item) in $list {
                    parcels[r].$list.push(item);
                }
            };
        }
        sort!(mobs);
        sort!(dropped);
        sort!(orbs);
        sort!(projectiles);
        sort!(falling);
        sort!(armor_stands);
        sort!(cushions);
        sort!(others);
        sort!(general);
        sort!(boats);
        sort!(carts);
        sort!(crystals);
        sort!(dragons);
        sort!(breath_clouds);
        sort!(tridents);
        sort!(rockets);
        sort!(ominous_spawners);
        sort!(tnts);
        let handed: FxHashSet<u32> = parcels
            .iter()
            .flat_map(|p| p.mobs.iter().map(|m| m.id))
            .collect();
        self.targets_left_behind(&handed, &targeted);
        for parcel in &mut parcels {
            self.pack_memory(parcel);
        }
        self.bind_lan_residents();
        dests.into_iter().zip(parcels).collect()
    }

    /// The mobs that stay and target a mob that left in a parcel: the target is its UUID from here on, asked for
    /// as any far target ([`Game::resolve_far_refs`]).
    fn targets_left_behind(&mut self, handed: &FxHashSet<u32>, uuids: &FxHashMap<u32, [i32; 4]>) {
        if handed.is_empty() || uuids.is_empty() {
            return;
        }
        let dim = self.dim;
        for i in 0..self.mobs.len() {
            let Some(Who::Mob(t)) = self.mobs[i].ai.target else {
                continue;
            };
            if !handed.contains(&t) {
                continue;
            }
            let Some(&uuid) = uuids.get(&t) else {
                continue;
            };
            let mob = self.mobs[i].id;
            self.mobs.update(i, |m| m.ai.target = None);
            self.regions.crossing.targets.insert(
                mob,
                FarRef {
                    uuid: horizon_client::lan::playerdata::ints_uuid(uuid),
                    dim,
                    asked: None,
                    again: 0,
                },
            );
        }
    }

    /// What this game remembers of the parcel's entities, moved into it; references to entities that stay become
    /// UUIDs.
    fn pack_memory(&mut self, parcel: &mut Parcel) {
        let mut ids = parcel.ids();
        ids.extend(parcel.memory.off_level.iter().map(|(id, _)| *id));
        // Save overlays keyed by kind and position travel once even when
        // several rows share one. Leaving one here would let a later merge
        // replace the receiver's current fields with those of the old game.
        if !self.persist.anon.is_empty() {
            let mut take = |kind: &'static str, at: Vec3| {
                if let Some((_, raw)) = self
                    .persist
                    .anon
                    .remove(&super::persist::anon_key(kind, at))
                {
                    parcel.memory.anon.push((kind, at, raw));
                }
            };
            for c in &parcel.crystals {
                take("minecraft:end_crystal", c.position);
            }
            for d in &parcel.dragons {
                take("minecraft:ender_dragon", d.position);
            }
            for orb in &parcel.orbs {
                take("minecraft:experience_orb", orb.position);
            }
            for p in &parcel.projectiles {
                take(p.kind.id(), p.position);
            }
            for f in &parcel.falling {
                if f.saved.is_none() {
                    take("minecraft:falling_block", f.position);
                }
            }
        }
        let going: FxHashSet<u32> = ids.iter().copied().collect();
        // References out of the parcel: by UUID from here on.
        for m in &mut parcel.mobs {
            if let Some(Who::Mob(t)) = m.ai.target
                && !going.contains(&t)
            {
                let uuid = self.uuid_for(t);
                m.ai.target = None;
                parcel.far.push(Far::Target {
                    mob: m.id,
                    uuid: horizon_client::lan::playerdata::ints_uuid(uuid),
                });
            }
            if let Some(replies) = self.regions.crossing.pets.get_mut(&self.dim) {
                replies.remove(&m.id);
            }
            self.regions.crossing.targets.remove(&m.id);
        }
        let mobs = parcel.mobs.iter_mut().map(|m| {
            let e = &mut m.extra;
            (
                m.id,
                &mut e.leash,
                &mut e.leash_player,
                &mut e.leash_pending,
            )
        });
        let boats = parcel.boats.iter_mut().map(|b| {
            (
                b.id,
                &mut b.leash,
                &mut b.leash_player,
                &mut b.leash_pending,
            )
        });
        for (entity, holder, player, pending) in mobs.chain(boats) {
            let far_holder = match *holder {
                Some(Holder::Mob(h) | Holder::Boat(h)) if !going.contains(&h) => {
                    Some(self.uuid_for(h))
                }
                Some(Holder::Player) => *player,
                _ => None,
            };
            if let Some(uuid) = far_holder {
                *holder = None;
                *player = None;
                *pending = Some(Pending::Uuid(uuid));
                parcel.far.push(Far::Leash {
                    mob: entity,
                    uuid: horizon_client::lan::playerdata::ints_uuid(uuid),
                });
            }
            self.regions.crossing.follow.remove(&entity);
            self.regions.crossing.leashes.remove(&entity);
        }
        for i in 0..parcel.projectiles.len() {
            if parcel.projectiles[i].owner_uuid.is_none()
                && let Some(Who::Mob(o)) = parcel.projectiles[i].owner
                && !going.contains(&o)
            {
                parcel.projectiles[i].owner_uuid = Some(self.uuid_for(o));
            }
        }
        let m = &mut parcel.memory;
        m.gateway_arrivals
            .extend(self.end.take_live_arrivals(&going));
        let dim = self.dim;
        for &id in &ids {
            if let Some(a) = self.entity_attachments.remove(&id) {
                m.attachments.push((id, a));
            }
            if let Some(u) = self.persist.uuids.remove(&id) {
                if self.persist.restored.contains(&u) {
                    m.restored.push(u);
                }
                m.uuids.push((id, u));
            }
            if let Some(t) = self.persist.raw.remove(&id) {
                m.raw.push((id, t));
            }
            if let Some(t) = self.persist.custom.remove(&id) {
                m.custom.push((id, t));
            }
            if let Some(s) = self.persist.passenger_slots.remove(&id) {
                m.passenger_slots.push((id, s));
            }
            (self.persist.stored_items).move_to(id, &mut m.stored_items);
            if self.persist.unsaved.remove(&id) {
                m.unsaved.push(id);
            }
            if let Some(v) = self.persist.no_physics.remove(&id) {
                m.no_physics.push((id, v));
            }
            if let Some(v) = self.persist.forced_meta.remove(&id) {
                m.forced_meta.push((id, v));
            }
            if self.died.remove(&id) {
                m.died.push(id);
            }
            if let Some(v) = self.love_cause.remove(&id) {
                m.love_cause.push((id, v));
            }
            if let Some(v) = self.last_hurt_by_player.remove(&id) {
                m.last_hurt_by_player.push((id, v));
            }
            if let Some(v) = self.lead_killers.remove(&id) {
                m.lead_killers.push((id, v));
            }
            if let Some(s) = self.portals.level.entities.remove(&id) {
                m.portal.push((id, s));
            }
            if let Some(g) = self.end.travel.travellers.remove(&id) {
                m.gateway.push((id, g));
            }
            if let Ok(i) = self.persist.live.binary_search_by_key(&id, |entry| entry.0) {
                let (id, kind, _) = self.persist.live.remove(i);
                m.live.push((id, kind));
            }
            if let Some(host) = self.lan.as_mut() {
                if let Some(c) = host.mob_players.remove(&id) {
                    m.mob_players.push((id, c));
                }
                if let Some(s) = host.mob_state.get_mut(&dim).and_then(|s| s.remove(&id)) {
                    m.mob_state.push((id, s));
                }
            }
        }
    }

    /// A parcel another region handed to this one: its entities join this game's level, with what was kept for
    /// them, and the references they lost are asked for. A parcel for another level than the one in place (the
    /// server thread's game, which ticks every level) waits until that level ticks.
    pub(super) fn adopt_parcel(&mut self, parcel: Parcel) {
        if parcel.dim.is_some_and(|d| d != self.dim) {
            self.regions.crossing.waiting.push(parcel);
            return;
        }
        // In exactly one save of each round: held until this game has written the round its sender wrote it in,
        // and written again if this game has written a later one (region_saves.rs).
        let written = self.save_round_written();
        if parcel.saved > written {
            self.regions.crossing.held.push(parcel);
            return;
        }
        if parcel.saved < written {
            self.regions.saves.resave = true;
        }
        self.adopt_parcel_now(parcel);
    }

    /// Unconditionally installs `parcel`'s entities, memory, and far references into this game's
    /// live lists (bypassing save-round gating). Used by normal adoption after round checks and by
    /// terminal writes (`stop_region`, landing) so no crossed entity is left stranded outside the
    /// entity lists when writing to disk.
    fn adopt_parcel_now(&mut self, mut parcel: Parcel) {
        let n = parcel.len() as u64;
        for (id, kind) in parcel.memory.live.drain(..) {
            if let Err(i) = self.persist.live.binary_search_by_key(&id, |entry| entry.0) {
                self.persist.live.insert(i, (id, kind, true));
            }
        }
        if let Some(min_seq) = parcel.unannounced_min_join_seq(&self.persist.live) {
            self.persist.joined_seq = self.persist.joined_seq.min(min_seq.saturating_prev());
        }
        let Parcel {
            mobs,
            dropped,
            orbs,
            projectiles,
            falling,
            armor_stands,
            cushions,
            others,
            general,
            boats,
            carts,
            crystals,
            dragons,
            breath_clouds,
            tridents,
            rockets,
            ominous_spawners,
            tnts,
            paintings,
            item_frames,
            fangs,
            memory,
            far,
            dim: _,
            saved: _,
        } = parcel;
        self.mobs.extend(mobs);
        self.dropped.extend(dropped);
        self.orbs.extend(orbs);
        // A pearl that crossed keeps its new chunk ticking here, or it would freeze before it can renew.
        self.tickets.adopt_ender_pearls(&projectiles);
        self.creatures.projectiles.extend(projectiles);
        self.falling.extend(falling);
        self.armor_stands.extend(armor_stands);
        self.cushions.extend(cushions);
        self.others.append(&mut others.into_iter().collect());
        let mut general = general;
        self.boats.extend(boats);
        self.carts.extend(carts);
        self.crystals.extend(crystals);
        for d in dragons {
            self.dragon.push(d);
        }
        self.breath_clouds
            .append(&mut breath_clouds.into_iter().collect());
        self.tridents.extend(tridents);
        self.rockets.extend(rockets);
        self.ominous_spawners
            .append(&mut ominous_spawners.into_iter().collect());
        self.tnts.extend(tnts);
        self.paintings.extend(paintings);
        self.item_frames.extend(item_frames);
        self.fangs.list.append(&mut fangs.into_iter().collect());
        let Memory {
            off_level,
            anon,
            mut stored_items,
            attachments,
            uuids,
            raw,
            custom,
            passenger_slots,
            unsaved,
            no_physics,
            forced_meta,
            restored,
            died,
            love_cause,
            last_hurt_by_player,
            lead_killers,
            portal,
            gateway,
            gateway_arrivals,
            live: _,
            mob_players,
            mob_state,
        } = memory;
        self.persist.off_level.extend(off_level);
        for (kind, at, tag) in anon {
            self.persist
                .anon
                .entry(super::persist::anon_key(kind, at))
                .or_insert((at, tag));
        }
        self.entity_attachments.extend(attachments);
        if !general.is_empty() {
            for row in &mut general {
                self.rebind_transferred_entity(row.id, row);
            }
            self.resident_entities.general.rows.extend(general);
            self.resident_entities.general.mount_writes =
                self.resident_entities.general.mount_writes.wrapping_add(1);
        }
        for (id, u) in uuids {
            self.persist.uuids.insert(id, u);
        }
        self.persist.raw.extend(raw);
        self.persist.custom.extend(custom);
        self.persist.passenger_slots.extend(passenger_slots);
        self.persist.stored_items.crossed(&mut stored_items);
        self.persist.unsaved.extend(unsaved);
        self.persist.no_physics.extend(no_physics);
        self.persist.forced_meta.extend(forced_meta);
        self.persist.restored.extend(restored);
        self.died.extend(died);
        self.love_cause.extend(love_cause);
        self.last_hurt_by_player.extend(last_hurt_by_player);
        self.lead_killers.extend(lead_killers);
        self.portals.level.entities.extend(portal);
        self.end.travel.travellers.extend(gateway);
        self.end.travel.arrivals.extend(gateway_arrivals);
        let dim = self.dim;
        if let Some(host) = self.lan.as_mut() {
            host.mob_players.extend(mob_players);
            host.mob_state.entry(dim).or_default().extend(mob_state);
        }
        self.bind_lan_residents();
        for f in far {
            match f {
                Far::Target { mob, uuid } => {
                    self.regions.crossing.targets.insert(
                        mob,
                        FarRef {
                            uuid,
                            dim: self.dim,
                            asked: None,
                            again: 0,
                        },
                    );
                }
                Far::Leash { mob: entity, uuid } => {
                    self.regions.crossing.leashes.insert(
                        entity,
                        FarRef {
                            uuid,
                            dim: self.dim,
                            asked: None,
                            again: 0,
                        },
                    );
                }
            }
        }
        self.regions
            .crossing
            .adopted
            .fetch_add(n, Ordering::Relaxed);
        self.resolve_far_refs();
    }

    /// The parcels the server thread's game kept for the level now in place, taken in.
    pub(super) fn adopt_waiting_parcels(&mut self) {
        if self.regions.crossing.waiting.is_empty() {
            return;
        }
        let dim = self.dim;
        let (now, later): (Vec<Parcel>, Vec<Parcel>) =
            std::mem::take(&mut self.regions.crossing.waiting)
                .into_iter()
                .partition(|p| p.dim.is_none_or(|d| d == dim));
        self.regions.crossing.waiting = later;
        for p in now {
            self.adopt_parcel(p);
        }
        self.write_crossed_entities();
    }

    /// Force-adopts every queued, held, and waiting parcel for the level in place into this game's
    /// live entity lists regardless of save round, so terminal shutdown writes (`stop_region`,
    /// idle/parked level close, server exit) write every crossed entity to disk. Parcels for other
    /// dimensions remain in `waiting` / `held` until those levels save.
    pub(super) fn adopt_parcels_for_terminal_write(&mut self) {
        self.adopt_parcels_unconditionally(false);
    }

    /// Adopts every queued, held, and waiting parcel for the level in place when a region lands
    /// back onto the server game (`take_region_back`, `land_resident_set`, `end_spent_region`).
    /// Preserves crash-safety `resave = true` whenever an adopted parcel carries `parcel.saved <
    /// written` (matching [`Game::adopt_parcel`]) so entities the sender saved without are written
    /// promptly on the next tick instead of waiting until the next autosave.
    pub(super) fn adopt_parcels_for_landing(&mut self) {
        self.adopt_parcels_unconditionally(true);
    }

    fn adopt_parcels_unconditionally(&mut self, mark_resave: bool) {
        let dim = self.dim;
        let written = self.save_round_written();
        let id = self
            .regions
            .link
            .as_ref()
            .map_or(super::region_tasks::SERVER, |l| l.id);
        let tasks = std::sync::Arc::clone(&self.regions.tasks);
        let abandoned = self.regions.abandoned.clone();
        for parcel in tasks.take_parcels(id, abandoned.as_deref()) {
            if parcel.dim.is_none_or(|d| d == dim) {
                if mark_resave && parcel.saved < written {
                    self.regions.saves.resave = true;
                }
                self.adopt_parcel_now(parcel);
            } else {
                self.regions.crossing.waiting.push(parcel);
            }
        }
        if !self.regions.crossing.held.is_empty() {
            let (now, later): (Vec<Parcel>, Vec<Parcel>) =
                std::mem::take(&mut self.regions.crossing.held)
                    .into_iter()
                    .partition(|p| p.dim.is_none_or(|d| d == dim));
            self.regions.crossing.held = later;
            for parcel in now {
                if mark_resave && parcel.saved < written {
                    self.regions.saves.resave = true;
                }
                self.adopt_parcel_now(parcel);
            }
        }
        if !self.regions.crossing.waiting.is_empty() {
            let (now, later): (Vec<Parcel>, Vec<Parcel>) =
                std::mem::take(&mut self.regions.crossing.waiting)
                    .into_iter()
                    .partition(|p| p.dim.is_none_or(|d| d == dim));
            self.regions.crossing.waiting = later;
            for parcel in now {
                if mark_resave && parcel.saved < written {
                    self.regions.saves.resave = true;
                }
                self.adopt_parcel_now(parcel);
            }
        }
    }

    /// The parcels held for a save round this game has written since, taken in.
    pub(super) fn release_held_parcels(&mut self) {
        if self.regions.crossing.held.is_empty() {
            return;
        }
        let written = self.save_round_written();
        let (now, later): (Vec<Parcel>, Vec<Parcel>) =
            std::mem::take(&mut self.regions.crossing.held)
                .into_iter()
                .partition(|p| p.saved <= written);
        self.regions.crossing.held = later;
        for p in now {
            self.adopt_parcel(p);
        }
        self.write_crossed_entities();
    }

    /// Hands the entities this game holds in another region's ground to that region, as a task for its next
    /// tick. A region game hands what stands in a chunk it does not hold and another region owns; the server
    /// thread's game (`set`: the level's resident regions) what stands in a chunk a resident region owns.
    pub(super) fn hand_off_strays(&mut self, shared: Option<&super::regions::SetShared>) {
        let link = self.regions.link.clone();
        let parcels = match (&link, shared) {
            (Some(link), _) => {
                let (shared, me) = (&link.shared, link.id);
                // A region gone home has given its ground back to the server thread's game.
                let owner = |c: (i32, i32)| {
                    let o = shared.map.owner_of_chunk(c)?;
                    if o.id == me {
                        None
                    } else if shared.server_owns(c) {
                        Some(super::region_tasks::SERVER)
                    } else {
                        Some(o.id)
                    }
                };
                self.take_strays(&owner)
            }
            (None, Some(shared)) => {
                let owner = |c: (i32, i32)| {
                    (!shared.server_owns(c))
                        .then(|| shared.map.owner_of_chunk(c).map(|o| o.id))
                        .flatten()
                };
                self.take_strays(&owner)
            }
            (None, None) => return,
        };
        for (dest, parcel) in parcels {
            let n = parcel.len() as u64;
            self.regions.crossing.handed.fetch_add(n, Ordering::Relaxed);
            log::debug!(
                "regions: {n} entities of {} handed to region {dest}",
                self.dim.id()
            );
            self.regions
                .tasks
                .parcel(dest, parcel, self.regions.abandoned.as_deref());
        }
    }

    /// Where the entity `uuid` this game holds stands.
    pub(super) fn place_of_entity(&self, uuid: u128) -> Option<FarPlace> {
        let t = self.target_by_uuid(uuid)?;
        let position = self.target_position(t)?;
        let center = self.selector_target_bounds(t).map_or_else(
            || Vec3::new(position[0], position[1], position[2]),
            |bounds| bounds.center(),
        );
        Some(FarPlace {
            dim: self.dim,
            position,
            center,
        })
    }

    /// Asks the game that holds `uuid` where it is: the answer comes on the channel at that game's next tick
    /// (None: nobody holds it).
    fn ask_place(&self, uuid: u128) -> std::sync::mpsc::Receiver<Option<FarPlace>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let gone = tx.clone();
        self.regions.tasks.entity(
            uuid,
            move |owner| {
                let _ = tx.send(owner.place_of_entity(uuid));
            },
            Some(Box::new(move |_| {
                let _ = gone.send(None);
            })),
            self.regions.abandoned.as_deref(),
        );
        rx
    }

    /// A far reference's state: resolved here (the entity's id in this game), still waiting, or answered.
    fn poll_far(&mut self, r: &mut FarRef, now: u64) -> FarPoll {
        if let Some(id) = self.local_id_of(r.uuid) {
            return FarPoll::Here(id);
        }
        match &r.asked {
            None if now >= r.again => {
                r.asked = Some((self.ask_place(r.uuid), now));
                FarPoll::Waiting
            }
            None => FarPoll::Waiting,
            Some((rx, asked)) => match rx.try_recv() {
                Ok(Some(place)) => {
                    r.asked = None;
                    FarPoll::There(place)
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => FarPoll::Gone,
                Err(std::sync::mpsc::TryRecvError::Empty)
                    if now.saturating_sub(*asked) >= FAR_ANSWER_TICKS =>
                {
                    FarPoll::Gone
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => FarPoll::Waiting,
            },
        }
    }

    /// The id of the entity `uuid` in this game, if it holds it (a mob or a boat).
    fn local_id_of(&self, uuid: u128) -> Option<u32> {
        use super::commands::Target;
        match self.target_by_uuid(uuid)? {
            Target::Mob(id) | Target::Boat(id) | Target::Cart(id) => Some(id),
            _ => None,
        }
    }

    /// The references this game's mobs and boats hold to entities in other regions, resolved as far as they can be this
    /// tick ([`Far`]).
    pub(super) fn resolve_far_refs(&mut self) {
        if self.regions.crossing.targets.is_empty() && self.regions.crossing.leashes.is_empty() {
            return;
        }
        let now = self.regions.tasks.now();
        let mut targets = std::mem::take(&mut self.regions.crossing.targets);
        let dim = self.dim;
        targets.retain(|&mob, r| {
            if r.dim != dim {
                return true;
            }
            let Some(i) = self.mobs.iter().position(|m| m.id == mob && !m.removed) else {
                return false;
            };
            match self.poll_far(r, now) {
                FarPoll::Here(id) => {
                    // The target came to this region (a merge, a hand-off): the mob has it again.
                    self.mobs.update(i, |m| m.ai.target = Some(Who::Mob(id)));
                    false
                }
                FarPoll::Waiting => true,
                FarPoll::Gone => false,
                FarPoll::There(place) => {
                    let m = &self.mobs[i];
                    let range = m.attrs.follow_range;
                    let d = distance_sq(m.position, place.position);
                    // `TargetGoal.canContinueToUse`: out of the follow range, or in another level, it lets go.
                    let keep = place.dim == self.dim && d <= range * range;
                    if keep {
                        r.again = now + FAR_TARGET_RETRY_TICKS;
                    }
                    keep
                }
            }
        });
        self.regions.crossing.targets.extend(targets);
        let mut leashes = std::mem::take(&mut self.regions.crossing.leashes);
        leashes.retain(|&id, r| {
            if r.dim != dim {
                return true;
            }
            enum Slot {
                Mob(usize),
                Boat(usize),
            }
            let pending = Some(Pending::Uuid(horizon_client::lan::playerdata::uuid_ints(
                r.uuid,
            )));
            let (slot, at, center, snap) = if let Some((i, m)) = self
                .mobs
                .iter()
                .enumerate()
                .find(|(_, m)| m.id == id && !m.removed && m.extra.leash_pending == pending)
            {
                (
                    Slot::Mob(i),
                    m.position,
                    m.bounds().center(),
                    Distances::for_mob(m).snap,
                )
            } else if let Some((i, b)) = self
                .boats
                .iter()
                .enumerate()
                .find(|(_, b)| b.id == id && b.leash_pending == pending)
            {
                (
                    Slot::Boat(i),
                    b.position,
                    b.bounds().center(),
                    b.leash_distances.snap,
                )
            } else {
                // The lead was restored, replaced or dropped while waiting.
                self.regions.crossing.follow.remove(&id);
                return false;
            };
            match self.poll_far(r, now) {
                // The lead's own tick restores a local holder, or expires a missing one.
                FarPoll::Here(_) | FarPoll::Gone => {
                    self.regions.crossing.follow.remove(&id);
                    false
                }
                FarPoll::Waiting => true,
                FarPoll::There(place) => {
                    if place.dim == self.dim && center.distance(place.center) <= snap {
                        // Within reach: route to the holder's region, where the lead ties again.
                        self.regions
                            .crossing
                            .follow
                            .insert(id, (place.position[0], place.position[2]));
                        true
                    } else {
                        // `Leashable.tickLeash`: a holder beyond reach or in another level breaks it.
                        self.regions.crossing.follow.remove(&id);
                        match slot {
                            Slot::Mob(i) => self.mobs.update(i, |m| m.extra.leash_pending = None),
                            Slot::Boat(i) => self.boats.update(i, |b| b.leash_pending = None),
                        }
                        self.drop_lead_item([at.x, at.y, at.z]);
                        false
                    }
                }
            }
        });
        self.regions.crossing.leashes.extend(leashes);
    }

    /// The UUID of the player on `conn` when another region's game holds them (a pearl they threw landed here).
    pub(super) fn far_pearl_owner(&self, conn: u32) -> Option<u128> {
        let host = self.lan.as_ref()?;
        if host.hub.guest(conn).is_some() {
            return None;
        }
        host.hub
            .roster_others_list()
            .into_iter()
            .find(|e| e.conn == conn)
            .map(|e| e.uuid)
    }

    /// The UUID of the player who threw pearl `p` when another region's game holds them, whatever connection the
    /// pearl is linked to: none (it joined this game from a chunk or a file, with its thrower elsewhere) or one
    /// they have left since.
    pub(super) fn far_pearl_owner_by_uuid(
        &self,
        p: &horizon_client::projectiles::Projectile,
    ) -> Option<u128> {
        let owner = p.owner_uuid?;
        self.lan
            .as_ref()?
            .hub
            .roster_others_list()
            .into_iter()
            .find(|e| horizon_client::lan::playerdata::uuid_ints(e.uuid) == owner)
            .map(|e| e.uuid)
    }

    /// `ThrownEnderpearl.onHit` for a thrower another game holds: their game takes them to `to` in this level.
    pub(super) fn send_far_pearl(
        &mut self,
        uuid: u128,
        to: horizon_core::geometry::Vec3,
        on_cooldown: bool,
    ) {
        let dim = self.dim;
        self.regions.tasks.entity(
            uuid,
            move |w| w.take_far_pearl(uuid, dim, to, on_cooldown),
            None,
            self.regions.abandoned.as_deref(),
        );
    }

    pub(super) fn send_far_pearl_hit(
        &mut self,
        uuid: u128,
        to: Vec3,
        on_cooldown: bool,
        impact: super::native_projectiles::PearlImpact,
    ) {
        let dim = self.dim;
        self.regions.tasks.entity(
            uuid,
            move |w| w.take_far_pearl_hit(uuid, dim, to, on_cooldown, Some(impact)),
            None,
            self.regions.abandoned.as_deref(),
        );
    }

    /// The pearl of the player `uuid` this game holds landed at `to` in level `dim`, in another game: as
    /// `ThrownEnderpearl.onHit` does for an owner it can take, 5% an endermite where they stood (when monsters
    /// spawn), 5 damage, and the teleport, handed on when `to` is another game's ground.
    fn take_far_pearl(
        &mut self,
        uuid: u128,
        dim: Dim,
        to: horizon_core::geometry::Vec3,
        on_cooldown: bool,
    ) {
        self.take_far_pearl_hit(uuid, dim, to, on_cooldown, None);
    }

    fn take_far_pearl_hit(
        &mut self,
        uuid: u128,
        dim: Dim,
        mut to: Vec3,
        on_cooldown: bool,
        impact: Option<super::native_projectiles::PearlImpact>,
    ) {
        use horizon_core::random::RandomSource;
        let Some(conn) = self
            .lan
            .as_ref()
            .and_then(|h| h.hub.guests.iter().find(|g| g.uuid == uuid && g.placed))
            .map(|g| g.conn)
        else {
            return;
        };
        let taken = self
            .as_guest(conn, |g| {
                let Some(from) = g.player.as_ref().map(|pl| pl.position) else {
                    return false;
                };
                let mut damage = 5.0;
                if let Some(impact) = impact
                    && let Some(owner) = g.native_acting_player().map(|p| p.entity())
                {
                    let before = g.dim;
                    let (target, amount, cancel) =
                        g.pearl_teleport_event(owner, impact, from, to, damage);
                    if cancel
                        || g.dim != before
                        || g.native_acting_player().map(|p| p.entity()) != Some(owner)
                        || g.player.as_ref().is_none_or(|p| p.position != from)
                    {
                        return false;
                    }
                    if target.iter().all(|v| v.is_finite()) {
                        to = Vec3::new(target[0], target[1], target[2]);
                    }
                    damage = amount;
                }
                if !g.player.as_ref().is_some_and(|p| {
                    horizon_client::projectiles::owner_can_take_pearl(
                        !p.health.dead_or_dying(),
                        g.sleeping.is_some(),
                    )
                }) {
                    return false;
                }
                if g.world.random.next_float() < 0.05
                    && g.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS)
                    && g.ui.difficulty != 0
                {
                    g.spawn_mob_raw("minecraft:endermite", [from.x, from.y, from.z], false);
                }
                if on_cooldown {
                    g.portals.player.cooldown = super::nether_portal::PLAYER_DELAY;
                }
                if damage >= 0.0 {
                    g.hurt_player_by("minecraft:ender_pearl", damage);
                }
                // Vanilla moves first. Finish the handoff even on lethal damage
                // so the player or their drops end up at the landing spot.
                true
            })
            .unwrap_or(false);
        if !taken {
            return;
        }
        self.audio.play(
            "minecraft:entity.player.teleport",
            Some([to.x, to.y, to.z]),
            1.0,
            1.0,
        );
        self.teleport_player_task(
            uuid,
            super::region_tasks::Arrival {
                dim,
                position: [to.x, to.y, to.z],
                rotation: None,
                keep_motion: false,
            },
        );
    }

    /// Whether the lead of mob or boat `id` waits for its holder's region to answer: its pending lead is not dropped yet.
    pub(super) fn far_leash_waits(&self, id: u32) -> bool {
        self.regions.crossing.leashes.contains_key(&id)
            || self.regions.crossing.follow.contains_key(&id)
    }
}

impl Game<'_> {
    /// A region's player beginning a trip through a portal into another level: kept for the end of the tick,
    /// when the player goes to the server thread with it ([`Game::send_portal_trips`]). False in the server's
    /// game, which makes the trip itself.
    pub(super) fn hand_portal_trip(
        &mut self,
        conn: u32,
        target: Dim,
        plan: Option<super::nether_portal::Plan>,
        credits_respawn: bool,
    ) -> bool {
        if self.regions.link.is_none() {
            return false;
        }
        if !self.regions.crossing.trips.iter().any(|(c, _)| *c == conn) {
            self.regions.crossing.trips.push((
                conn,
                super::region_tasks::PortalTrip {
                    target,
                    plan,
                    credits_respawn,
                    respawn: None,
                },
            ));
        }
        true
    }

    /// The players whose portal trip began this tick, handed to the server thread with it: it makes the trip
    /// from their place here, and the region does not land for it.
    pub(super) fn send_portal_trips(&mut self) {
        if self.regions.crossing.trips.is_empty() {
            return;
        }
        let dim = self.dim;
        for (conn, trip) in std::mem::take(&mut self.regions.crossing.trips) {
            let Some(position) = self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .map(|g| g.position)
            else {
                continue;
            };
            // The hook would leave this ground with its owner, and no region could end it there.
            if let Some(play) = self.lan.as_mut().and_then(|h| h.play.get_mut(&conn)) {
                play.hook.discard();
            }
            let Some(kit) = self.take_player_kit(conn, dim) else {
                continue;
            };
            self.bind_lan_residents();
            self.regions.conns_dirty = true;
            log::debug!(
                "regions: player on connection {conn} goes through a portal to {}",
                trip.target.id()
            );
            let sent = self.regions.tasks.hand_off(
                super::region_tasks::HandOff {
                    kit,
                    from: dim,
                    arrival: super::region_tasks::Arrival {
                        dim,
                        position,
                        rotation: None,
                        keep_motion: false,
                    },
                    trip: Some(trip),
                    respawn: false,
                },
                self.regions.abandoned.as_deref(),
            );
            self.handed_over(conn, sent);
        }
    }

    /// The portal arrivals of a region's game that are not for its own ground (another level, another region's
    /// part, no region's), sent where they land: the region that owns their place, or the server thread. The
    /// server's game sends those for a level with resident regions to the region that owns their place.
    pub(super) fn route_portal_arrivals(&mut self, shared: Option<&super::regions::SetShared>) {
        use super::region_tasks::SERVER;
        let dim = self.dim;
        let parcels = match (self.regions.link.clone(), shared) {
            (Some(link), _) => self.take_arrivals_by(|d, chunk| {
                if d != dim {
                    return Some(SERVER);
                }
                match link.shared.map.owner_of_chunk(chunk) {
                    Some(o) if o.id == link.id => None,
                    Some(o) => Some(o.id),
                    None => Some(SERVER),
                }
            }),
            (None, Some(shared)) => self.take_arrivals_by(|d, chunk| {
                if d != dim || shared.server_owns(chunk) {
                    return None;
                }
                shared.map.owner_of_chunk(chunk).map(|o| o.id)
            }),
            (None, None) => return,
        };
        for (dest, parcel) in parcels {
            log::debug!("regions: {} portal arrivals sent to {dest}", parcel.len());
            self.regions.tasks.send_arrivals(dest, parcel);
        }
        if self.regions.link.is_some() {
            let waiting = self.arrivals_waiting_here() > 0;
            let c = &mut self.regions.crossing;
            c.arrivals_stuck = if waiting { c.arrivals_stuck + 1 } else { 0 };
        }
    }

    /// Pending End gateway arrivals whose destination chunk is outside this game's owned area,
    /// routed as `Parcel`s to the region that owns the destination chunk (or to `SERVER` when no
    /// region owns it). Exits owned by this game remain here to load and resolve locally.
    pub(super) fn route_end_gateway_arrivals(
        &mut self,
        shared: Option<&super::regions::SetShared>,
    ) {
        if self.end.travel.arrivals.is_empty() {
            return;
        }
        use super::region_tasks::SERVER;
        let link = self.regions.link.clone();
        if link.is_none() && shared.is_none() {
            return;
        }
        let dest_for = |chunk: (i32, i32)| -> Option<RegionId> {
            match (&link, shared) {
                (Some(link), _) => match link.shared.map.owner_of_chunk(chunk) {
                    Some(o) if o.id == link.id && !link.shared.server_holds(chunk) => None,
                    Some(o) if !link.shared.server_owns(chunk) => Some(o.id),
                    _ => Some(SERVER),
                },
                (None, Some(shared)) => {
                    if shared.server_owns(chunk) {
                        None
                    } else {
                        shared.map.owner_of_chunk(chunk).map(|o| o.id)
                    }
                }
                (None, None) => None,
            }
        };
        let mut kept = Vec::new();
        let mut dests: Vec<RegionId> = Vec::new();
        let mut parcels: Vec<Parcel> = Vec::new();
        let mut live_dest: FxHashMap<u32, usize> = FxHashMap::default();
        let saved = self.save_round_written();
        for arrival in std::mem::take(&mut self.end.travel.arrivals) {
            let Some(dest) = dest_for(arrival.target_chunk()) else {
                kept.push(arrival);
                continue;
            };
            let idx = if let Some(i) = dests.iter().position(|&d| d == dest) {
                i
            } else {
                dests.push(dest);
                parcels.push(Parcel {
                    dim: Some(self.dim),
                    saved,
                    ..Parcel::default()
                });
                dests.len() - 1
            };
            if let Some(id) = arrival.live_id() {
                live_dest.insert(id, idx);
            }
            parcels[idx].memory.gateway_arrivals.push(arrival);
        }
        self.end.travel.arrivals = kept;
        if dests.is_empty() {
            return;
        }
        if !live_dest.is_empty() {
            // Pull mounted riders along with a travelling vehicle or mount.
            for _ in 0..8 {
                let mut added = false;
                for m in self.mobs.iter() {
                    if live_dest.contains_key(&m.id) {
                        continue;
                    }
                    if let Some(mount) = m.extra.mount
                        && let Some(&idx) = live_dest.get(&mount)
                    {
                        live_dest.insert(m.id, idx);
                        added = true;
                    }
                }
                if !added {
                    break;
                }
            }
            let mut targeted: Vec<u32> = self
                .mobs
                .iter()
                .filter_map(|m| match m.ai.target {
                    Some(Who::Mob(t)) => Some(t),
                    _ => None,
                })
                .collect();
            targeted.sort_unstable();
            targeted.dedup();
            let here: FxHashSet<u32> = if targeted.is_empty() {
                FxHashSet::default()
            } else {
                self.mobs.iter().map(|m| m.id).collect()
            };
            let targeted: FxHashMap<u32, [i32; 4]> = targeted
                .into_iter()
                .filter(|t| here.contains(t))
                .map(|t| (t, self.uuid_for(t)))
                .collect();
            for (r, m) in take_by_id(&mut self.mobs, &live_dest, |m| m.id) {
                parcels[r].mobs.push(m);
            }
            for (r, d) in take_by_id(&mut self.dropped, &live_dest, |d| d.id) {
                parcels[r].dropped.push(d);
            }
            for (r, b) in take_by_id(&mut self.boats, &live_dest, |b| b.id) {
                parcels[r].boats.push(b);
            }
            for (r, c) in take_by_id(&mut self.carts, &live_dest, |c| c.id) {
                parcels[r].carts.push(c);
            }
            let handed: FxHashSet<u32> = parcels
                .iter()
                .flat_map(|p| p.mobs.iter().map(|m| m.id))
                .collect();
            self.targets_left_behind(&handed, &targeted);
            self.bind_lan_residents();
        }
        for parcel in &mut parcels {
            self.pack_memory(parcel);
        }
        for (dest, parcel) in dests.into_iter().zip(parcels) {
            let n = parcel.len() as u64;
            self.regions.crossing.handed.fetch_add(n, Ordering::Relaxed);
            log::debug!(
                "regions: {} End gateway arrivals of {} routed to region {dest}",
                parcel.memory.gateway_arrivals.len(),
                self.dim.id()
            );
            self.regions
                .tasks
                .parcel(dest, parcel, self.regions.abandoned.as_deref());
        }
    }
}

enum FarPoll {
    Here(u32),
    Waiting,
    There(FarPlace),
    Gone,
}

fn distance_sq(a: horizon_core::geometry::Vec3, b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (a.x - b[0], a.y - b[1], a.z - b[2]);
    dx * dx + dy * dy + dz * dz
}

#[test]
fn pet_replies_survive_another_level_pass_and_region_absorption() {
    let mut server = Crossing::default();
    let mut region = Crossing::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let (other_tx, other_rx) = std::sync::mpsc::channel();
    server
        .pets
        .entry(Dim::Overworld)
        .or_default()
        .insert(611, rx);
    region
        .pets
        .entry(Dim::Overworld)
        .or_default()
        .insert(612, other_rx);
    server.absorb_pet_replies(&mut region);

    // An empty Nether pass must not discard either Overworld receiver.
    assert!(server.take_pet_replies(Dim::Nether).is_empty());
    let pos = Vec3::new(4.5, 64.0, 5.5);
    tx.send((13, pos)).unwrap();
    other_tx.send((14, pos)).unwrap();
    let replies = server.take_pet_replies(Dim::Overworld);
    assert_eq!(replies[&611].try_recv().unwrap().0, 13);
    assert_eq!(replies[&612].try_recv().unwrap().0, 14);
}

#[test]
#[ignore = "daily"]
fn a_mob_crosses_a_region_border_with_the_mods_entity_it_rides() {
    use crate::game::{
        general::save_load_tests::{record_tag, with_types},
        region_teleport_tests::on_server_stack,
        regions::tests::spare_game,
    };
    use horizon_client::items::ItemStack;

    on_server_stack(|| {
        with_types(|g| {
            let mut other = spare_game(g);
            other.save = Arc::clone(&g.save);
            other.world_root = g.save.root.clone();
            g.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            other
                .world
                .chunks
                .insert((1, 0), Arc::new(horizon_client::chunk::Chunk::empty(1, 0)));
            let tag = record_tag("mymod:robot", [1, 2, 3, 4], b"cargo", vec![]);
            g.load_listed("mymod:robot", None, None, tag).unwrap();
            let robot = g.resident_entities.general.rows[0].id;
            let pig = g.take_entity_id();
            let ty = g.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut mob = Mob::new(pig, ty, Vec3::new(15.9, 64.0, 1.0), 0.0);
            mob.extra.equipment[0] = Some(ItemStack::new("minecraft:diamond", 1));
            g.mobs.push(mob);
            g.persist.uuids.insert(pig, [1, 2, 3, 5]);
            assert!(g.entity_start_riding(g.entity(pig).unwrap(), g.entity(robot).unwrap(), true));
            let owner = |key| (key == (1, 0)).then_some(2);
            g.resident_entities.general.rows[0].position.x = 15.9;
            g.mobs[0].position.x = 16.1;
            assert!(g.take_strays(&owner).is_empty());
            g.mobs[0].position.x = 15.9;
            g.resident_entities.general.rows[0].position.x = 16.1;
            for (dest, parcel) in g.take_strays(&owner) {
                assert_eq!(dest, 2);
                other.adopt_parcel(parcel);
            }
            assert!(g.mobs.is_empty() && g.resident_entities.general.rows.is_empty());
            assert_eq!(other.resident_entities.general.rows[0].id, robot);
            let chunk = other.world.chunks.remove(&(1, 0)).unwrap();
            other.unload_entities(&[chunk]);
            assert!(other.mobs.is_empty() && other.resident_entities.general.rows.is_empty());
            other.save.flush().unwrap();
            let disk = horizon_client::save::SaveDir::new(
                other.world_root.clone(),
                horizon_client::save::LevelShape::OVERWORLD,
            );
            let mut other = spare_game(g);
            other
                .world
                .chunks
                .insert((1, 0), Arc::new(horizon_client::chunk::Chunk::empty(1, 0)));
            other
                .world
                .queue_entity_nbt((1, 0), disk.try_load_entities(1, 0).unwrap());
            other.spawn_loaded_entities();
            assert_eq!(other.resident_entities.general.rows.len(), 1);
            let robot = &other.resident_entities.general.rows[0];
            assert_eq!(robot.uuid, [1, 2, 3, 4]);
            assert_eq!(other.mobs.len(), 1);
            assert_eq!(
                other.persist.uuids.get(&other.mobs[0].id),
                Some(&[1, 2, 3, 5])
            );
            assert_eq!(other.mobs[0].extra.mount, Some(robot.id));
            assert_eq!(
                &*other.mobs[0].extra.equipment[0].as_ref().unwrap().item,
                "minecraft:diamond"
            );
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_guest_keeps_the_whole_mod_vehicle_in_its_region() {
    use crate::game::general::save_load_tests::{record_tag, with_types};
    with_types(|g| {
        let _rx = crate::game::lan::world_spawn_sync_tests::host_for(g);
        let tag = record_tag("mymod:robot", [1, 2, 3, 4], b"", vec![]);
        g.load_listed("mymod:robot", None, None, tag).unwrap();
        let robot = g.resident_entities.general.rows[0].id;
        let pig = g.take_entity_id();
        let ty = g.res.mob_types().get("minecraft:pig").unwrap().clone();
        g.mobs
            .push(Mob::new(pig, ty, Vec3::new(16.1, 64.0, 1.0), 0.0));
        assert!(g.entity_start_riding(g.entity(pig).unwrap(), g.entity(robot).unwrap(), true));
        g.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(1, |guest| {
                guest.dimension = "minecraft:overworld".into();
                guest.vehicle = Some(robot);
            })
            .unwrap();
        g.resident_entities.general.rows[0].position.x = 16.1;
        assert!(
            g.take_strays(&|key| (key == (1, 0)).then_some(2))
                .is_empty()
        );
        assert_eq!(
            g.mobs[0].extra.mount,
            Some(g.resident_entities.general.rows[0].id)
        );
    });
}

#[test]
#[ignore = "daily"]
fn short_and_long_leashes_follow_a_remote_holder_by_box_center() {
    use crate::game::{boats::Boat, regions::tests::region_of_two_far_players};
    use horizon_client::lan::playerdata::uuid_ints;

    crate::game::region_teleport_tests::on_server_stack(|| {
        region_of_two_far_players(|a, spare, _shared, spares| {
            spares.give(spare);
            let mut b = a.region_topology().born.into_iter().next().unwrap().game;
            a.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |p| {
                    p.position = [0.5, 64.0, 5.0];
                })
                .unwrap();
            // A forced handoff separated the leads from their player. The pig's feet
            // are 0.45 blocks above the player's, their centres only 0.1 apart.
            let pig = a.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut pig = Mob::new(701, pig, Vec3::new(0.6, 64.45, 5.0), 0.0);
            pig.extra.leash = Some(Holder::Player);
            pig.extra.leash_player = Some(uuid_ints(12));
            pig.extra.leash_distances = Some(Arc::new(Distances {
                elastic: 0.2,
                snap: 0.2,
            }));
            // A happy ghast's unmodified lead reaches 16 blocks, enough for this 13-block gap.
            let ghast = a
                .res
                .mob_types()
                .get("minecraft:happy_ghast")
                .unwrap()
                .clone();
            let mut ghast = Mob::new(702, ghast, Vec3::new(13.5, 64.0, 5.0), 0.0);
            ghast.extra.leash = Some(Holder::Player);
            ghast.extra.leash_player = Some(uuid_ints(12));
            // The boat is still in B's ground. Its long tow line reaches the player in A.
            let mut boat = Boat::new(710, "oak".into(), Vec3::new(4800.5, 64.0, 5.0), 0.0);
            boat.leash = Some(Holder::Player);
            boat.leash_player = Some(uuid_ints(12));
            boat.leash_distances = Distances {
                elastic: 5000.0,
                snap: 5000.0,
            };
            boat.age = 200;
            let mut parcel = Parcel {
                dim: Some(a.dim),
                mobs: vec![pig, ghast],
                boats: vec![boat],
                ..Parcel::default()
            };
            a.pack_memory(&mut parcel);
            b.adopt_parcel(parcel);
            // An old boat must wait for the reply even past the saved-leash timeout.
            let mut boat = b.boats.remove(0);
            b.tick_boat_leash(&mut boat);
            b.boats.push(boat);
            a.run_region_tasks();
            b.resolve_far_refs();
            assert!(!b.dropped.iter().any(|d| &*d.stack.item == "minecraft:lead"));

            b.hand_off_strays(None);
            a.run_region_tasks();
            a.tick_leads();
            for id in [701, 702] {
                let m = a.mobs.iter().find(|m| m.id == id).unwrap();
                assert_eq!(m.extra.leash, Some(Holder::Player));
            }
            let mut boat = a.boats.remove(0);
            a.tick_boat_leash(&mut boat);
            assert_eq!(boat.leash, Some(Holder::Player));
            a.boats.push(boat);
            // Once restored, its holder anchors it in A even though the boat stands in B.
            a.hand_off_strays(None);
            assert_eq!(a.boats[0].id, 710);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_leashed_mob_and_its_rider_follow_the_knot_across_a_region_border() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        crate::game::native_entity_refs::tests::with_game(|g| {
            let mut other = crate::game::regions::tests::spare_game(g);
            g.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            other
                .world
                .chunks
                .insert((1, 0), Arc::new(horizon_client::chunk::Chunk::empty(1, 0)));
            let kind = g.res.mob_types().get("minecraft:pig").unwrap().clone();
            let root = g.take_entity_id();
            let rider = g.take_entity_id();
            let mut leashed = Mob::new(root, kind.clone(), Vec3::new(15.9, 64.0, 4.0), 0.0);
            leashed.extra.leash = Some(Holder::Knot([16, 64, 4]));
            let mut passenger = Mob::new(rider, kind, Vec3::new(16.1, 64.0, 4.0), 0.0);
            passenger.extra.mount = Some(root);
            passenger.extra.vehicle_order = i64::from(rider);
            g.mobs.extend([leashed, passenger]);
            g.persist.uuids.insert(root, [9, 5, 0, 0]);
            g.persist.uuids.insert(rider, [9, 5, 1, 0]);

            let parcels = g.take_strays(&|key| (key == (1, 0)).then_some(2));
            assert_eq!(parcels.len(), 1);
            let (destination, parcel) = parcels.into_iter().next().unwrap();
            assert_eq!(destination, 2);
            other.adopt_parcel(parcel);
            assert!(g.mobs.is_empty());
            let root = other.mobs.iter().find(|m| m.id == root).unwrap();
            assert_eq!(root.extra.leash, Some(Holder::Knot([16, 64, 4])));
            let rider = other.mobs.iter().find(|m| m.id == rider).unwrap();
            assert_eq!(rider.extra.mount, Some(root.id));
        });
    });
}

#[cfg(test)]
fn hand_over_chain(bottom: &'static [&'static str]) {
    use horizon_core::nbt::Tag;
    crate::game::region_teleport_tests::on_server_stack(move || {
        crate::game::native_entity_refs::tests::with_game(|g| {
            let mut other = crate::game::regions::tests::spare_game(g);
            let mut tags = vec![];
            let seats = bottom.len() as i32 + 10;
            for n in (0..seats).rev() {
                let kind = bottom.get(n as usize).copied().unwrap_or("minecraft:pig");
                let x = if n == 0 { 16.1f64 } else { 15.9 };
                tags = vec![Tag::compound([
                    ("id", Tag::String(kind.into())),
                    ("UUID", Tag::IntArray(vec![1, 2, 3, n])),
                    (
                        "Pos",
                        Tag::List([x, 64.0, 1.0].map(|v| Tag::Double(v.to_bits())).to_vec()),
                    ),
                    ("Passengers", Tag::List(tags)),
                ])];
            }
            g.world.queue_entity_nbt((0, 0), tags);
            g.spawn_loaded_entities();
            assert_eq!(g.mobs.len(), 10);
            for (_, parcel) in g.take_strays(&|key| (key == (1, 0)).then_some(2)) {
                other.adopt_parcel(parcel);
            }
            assert!(
                g.mobs.is_empty()
                    && g.boats.is_empty()
                    && g.armor_stands.is_empty()
                    && g.others.is_empty()
            );
            let mut vehicle = None;
            for n in 0..seats {
                let id = other.vehicle_by_uuid([1, 2, 3, n]).unwrap();
                assert_eq!(other.passenger_vehicle(id), vehicle);
                vehicle = Some(id);
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_region_hands_over_every_seat_above_a_boat() {
    hand_over_chain(&["minecraft:oak_boat"]);
}
