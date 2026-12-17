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
//! What travels together: a vehicle with its passengers, and a leashed mob with whoever holds its lead, both go
//! where the root (the bottom vehicle, the lead's holder, a fence knot) stands. A tree with a player in it is
//! left alone: players move between regions by their own hand-off (region_handoff.rs).
//!
//! References to entities that stay behind become UUIDs ([`Far`]): an attack target, a lead's holder, a
//! projectile's owner. The new region resolves each against its own entities, or asks the entity's queue
//! where it is (`region_tasks.rs`): a target out of the mob's follow range or in another level is dropped (vanilla's
//! `TargetGoal.canContinueToUse`), a holder within the lead's reach takes the mob to its own region, one beyond it
//! or in another level breaks the lead (`Leashable.tickLeash`).
use super::region_map::RegionId;
use super::regions::Route;
use super::{Dim, Game, Mob};
use horizon_client::fast_hash::{FxHashMap, FxHashSet};
use horizon_client::join_seq::{JoinList, Joined, ResidentList};
use horizon_client::mobs::Who;
use horizon_client::mobs::leash::{Holder, Pending};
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
    /// Mobs whose lead's holder is in another region: the question asked about the holder.
    leashes: FxHashMap<u32, FarRef>,
    /// Mobs that go where another entity stands at the next hand-off (a lead's holder in another region): the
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
    /// The level of the mob that holds the reference: the server thread's game keeps them for every level.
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
}

/// What a parcel's entities pointed at that did not travel with them.
#[derive(Clone, Copy, Debug)]
enum Far {
    /// A mob's attack target.
    Target { mob: u32, uuid: u128 },
    /// A mob's lead holder (now its `leash_pending`).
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
    falling: Vec<super::FallingBlock>,
    armor_stands: Vec<horizon_client::entities::ArmorStand>,
    cushions: Vec<horizon_client::entities::Cushion>,
    others: Vec<super::commands::OtherEntity>,
    general: Vec<super::general::GeneralRow>,
    boats: Vec<super::boats::Boat>,
    carts: Vec<super::minecarts::Minecart>,
    crystals: Vec<super::dragon::Crystal>,
    breath_clouds: Vec<super::dragon::Breath>,
    tridents: Vec<super::trident::ThrownTrident>,
    rockets: Vec<super::fireworks::Rocket>,
    ominous_spawners: Vec<super::ominous_item_spawner::OminousItemSpawner>,
    tnts: Vec<super::tnt::PrimedTnt>,
    memory: Memory,
    far: Vec<Far>,
}

/// What a game remembers of entities by id, outside their own structs.
#[derive(Default)]
struct Memory {
    attachments: Vec<(u32, horizon_mod_runtime::attachments::Attachments)>,
    uuids: Vec<(u32, [i32; 4])>,
    raw: Vec<(u32, horizon_core::nbt::Tag)>,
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
            + self.breath_clouds.len()
            + self.tridents.len()
            + self.rockets.len()
            + self.ominous_spawners.len()
            + self.tnts.len()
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
        ids.extend(self.breath_clouds.iter().map(|b| b.id));
        ids.extend(self.tridents.iter().map(|t| t.id));
        ids.extend(self.rockets.iter().map(|r| r.id));
        ids.extend(self.ominous_spawners.iter().map(|o| o.id));
        ids.extend(self.tnts.iter().map(|t| t.id));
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
    let taken: Vec<T> = list
        .extract_if(
            |item| match at(item).and_then(|(x, z)| route.of_block(x, z)) {
                Some(r) => {
                    places.push(r);
                    true
                }
                None => false,
            },
        )
        .collect();
    places.into_iter().zip(taken).collect()
}

fn take_by_id<T: Joined, const DIRECT: bool>(
    list: &mut JoinList<T, DIRECT>,
    dest_of: &FxHashMap<u32, usize>,
    id_of: impl Fn(&T) -> u32,
) -> Vec<(usize, T)> {
    let mut places = Vec::new();
    let taken: Vec<T> = list
        .extract_if(|item| match dest_of.get(&id_of(item)).copied() {
            Some(r) => {
                places.push(r);
                true
            }
            None => false,
        })
        .collect();
    places.into_iter().zip(taken).collect()
}

fn take_resident<T: Joined>(
    list: &mut ResidentList<T>,
    route: &Strays<'_>,
    at: impl Fn(&T) -> Option<(f64, f64)>,
) -> Vec<(usize, T)> {
    let mut places = Vec::new();
    let taken: Vec<T> = list
        .extract_if(
            |item| match at(item).and_then(|(x, z)| route.of_block(x, z)) {
                Some(r) => {
                    places.push(r);
                    true
                }
                None => false,
            },
        )
        .collect();
    places.into_iter().zip(taken).collect()
}

fn v3(p: &horizon_core::geometry::Vec3) -> Option<(f64, f64)> {
    Some((p.x, p.z))
}

fn a3(p: &[f64; 3]) -> Option<(f64, f64)> {
    Some((p[0], p[2]))
}

impl Game<'_> {
    /// Where each mob goes when it leaves its region's ground: where its root stands (the bottom vehicle it
    /// rides, the holder of its lead, the fence knot it is tied to), and nowhere (it stays) when a player is in its
    /// tree. Only mobs that ride, are leashed or follow another entity are in the map; the others go by their own
    /// place.
    fn mob_anchors(&self, pinned_gateway: &FxHashSet<u32>) -> FxHashMap<u32, Option<(f64, f64)>> {
        let mut out = FxHashMap::default();
        let mut ridden: FxHashSet<u32> = self
            .lan
            .as_ref()
            .map(|h| h.hub.guests.iter().filter_map(|g| g.vehicle).collect())
            .unwrap_or_default();
        // Entities waiting on a locally-owned End gateway arrival stay pinned here until their
        // exit chunk loads and resolves, rather than bouncing back to their source region.
        ridden.extend(pinned_gateway.iter().copied());
        let index: FxHashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.extra.mount.is_some()
                    || m.extra.leash.is_some()
                    || m.extra.rider.is_some()
                    || ridden.contains(&m.id)
            })
            .map(|(i, m)| (m.id, i))
            .collect();
        if index.is_empty() && self.regions.crossing.follow.is_empty() {
            return out;
        }
        let all: FxHashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
        let vehicle_at = |id: u32| -> Option<(f64, f64)> {
            if let Some(b) = self.boats.iter().find(|b| b.id == id) {
                return Some((b.position.x, b.position.z));
            }
            self.carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.position.x, c.position.z))
        };
        for &id in index.keys() {
            let mut at = None;
            let mut pinned = false;
            let mut cur = id;
            for _ in 0..8 {
                if ridden.contains(&cur) {
                    pinned = true;
                    break;
                }
                let Some(&i) = all.get(&cur) else {
                    // A boat or cart at the bottom of the tree, or a mob this game does not hold.
                    if ridden.contains(&cur) {
                        pinned = true;
                    }
                    at = vehicle_at(cur).or(at);
                    break;
                };
                let m = &self.mobs[i];
                at = Some((m.position.x, m.position.z));
                if let Some(&p) = self.regions.crossing.follow.get(&cur) {
                    at = Some(p);
                    break;
                }
                if let Some(v) = m.extra.mount {
                    cur = v;
                    continue;
                }
                match m.extra.leash {
                    Some(Holder::Mob(h)) | Some(Holder::Boat(h)) => cur = h,
                    Some(Holder::Knot(p)) => {
                        at = Some((f64::from(p[0]) + 0.5, f64::from(p[2]) + 0.5));
                        break;
                    }
                    Some(Holder::Player) => {
                        // The holder is a player of this game: the mob stays with them.
                        let held_here = m.extra.leash_player.is_some_and(|u| {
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
            );
        }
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
        let pinned_vehicles: FxHashSet<u32> = self
            .lan
            .as_ref()
            .map(|h| h.hub.guests.iter().filter_map(|g| g.vehicle).collect())
            .unwrap_or_default();
        let chunks = &self.world.chunks;
        let held = |c: (i32, i32)| chunks.contains_key(&c);
        let route = Strays {
            held: &held,
            owner,
            dests: RefCell::new(Vec::new()),
        };
        // Mobs by their root's place; a boat or cart another mob rides goes with that tree's root, which is the
        // vehicle itself (its passengers are routed to it above).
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
            (!gateway_waiting.contains(&d.id))
                .then_some(())
                .and_then(|()| v3(&d.position))
        });
        let orbs = take_from(&mut self.orbs, &route, |o| v3(&o.position));
        let projectiles = take_from(&mut self.creatures.projectiles, &route, |p| v3(&p.position));
        let falling = take_from(&mut self.falling, &route, |f| v3(&f.position));
        let armor_stands = take_from(&mut self.armor_stands, &route, |s| v3(&s.position));
        let cushions = take_from(&mut self.cushions, &route, |c| v3(&c.position));
        let others = take_resident(&mut self.others, &route, |o| v3(&o.position));
        let general = take_from(&mut self.resident_entities.general.rows, &route, |g| {
            v3(&g.position)
        });
        let boats = take_from(&mut self.boats, &route, |b| {
            (!pinned_vehicles.contains(&b.id) && !gateway_waiting.contains(&b.id))
                .then_some(())
                .and_then(|()| v3(&b.position))
        });
        let carts = take_from(&mut self.carts, &route, |c| {
            (!pinned_vehicles.contains(&c.id) && !gateway_waiting.contains(&c.id))
                .then_some(())
                .and_then(|()| v3(&c.position))
        });
        let crystals = take_from(&mut self.crystals, &route, |c| v3(&c.position));
        let breath_clouds = take_resident(&mut self.breath_clouds, &route, |b| a3(&b.at));
        let tridents = take_from(&mut self.tridents, &route, |t| v3(&t.position));
        let rockets = take_from(&mut self.rockets, &route, |r| v3(&r.position));
        let ominous_spawners =
            take_resident(&mut self.ominous_spawners, &route, |o| a3(&o.position));
        let tnts = take_from(&mut self.tnts, &route, |t| v3(&t.position));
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
        let ids = parcel.ids();
        let going: FxHashSet<u32> = ids.iter().copied().collect();
        // References out of the parcel: by UUID from here on.
        for i in 0..parcel.mobs.len() {
            let mob = parcel.mobs[i].id;
            if let Some(Who::Mob(t)) = parcel.mobs[i].ai.target
                && !going.contains(&t)
            {
                let uuid = self.uuid_for(t);
                parcel.mobs[i].ai.target = None;
                parcel.far.push(Far::Target {
                    mob,
                    uuid: horizon_client::lan::playerdata::ints_uuid(uuid),
                });
            }
            // A lead held by a player who stays (in this region's hub) or by an entity that stays.
            let far_holder = match parcel.mobs[i].extra.leash {
                Some(Holder::Mob(h) | Holder::Boat(h)) if !going.contains(&h) => {
                    Some(self.uuid_for(h))
                }
                Some(Holder::Player) => parcel.mobs[i].extra.leash_player,
                _ => None,
            };
            if let Some(uuid) = far_holder {
                let m = &mut parcel.mobs[i];
                m.extra.leash = None;
                m.extra.leash_player = None;
                m.extra.leash_pending = Some(Pending::Uuid(uuid));
                parcel.far.push(Far::Leash {
                    mob,
                    uuid: horizon_client::lan::playerdata::ints_uuid(uuid),
                });
            }
            if let Some(replies) = self.regions.crossing.pets.get_mut(&self.dim) {
                replies.remove(&mob);
            }
            self.regions.crossing.follow.remove(&mob);
            self.regions.crossing.targets.remove(&mob);
            self.regions.crossing.leashes.remove(&mob);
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
            if let Some(s) = self.persist.passenger_slots.remove(&id) {
                m.passenger_slots.push((id, s));
            }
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
            if let Some(s) = self.portals.entities.remove(&id) {
                m.portal.push((id, s));
            }
            if let Some(g) = self.end.gateways.remove(&id) {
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
            breath_clouds,
            tridents,
            rockets,
            ominous_spawners,
            tnts,
            memory,
            far,
            dim: _,
            saved: _,
        } = parcel;
        self.mobs.extend(mobs);
        self.dropped.extend(dropped);
        self.orbs.extend(orbs);
        self.creatures.projectiles.extend(projectiles);
        self.falling.extend(falling);
        self.armor_stands.extend(armor_stands);
        self.cushions.extend(cushions);
        self.others.append(&mut others.into_iter().collect());
        let mut general = general;
        self.boats.extend(boats);
        self.carts.extend(carts);
        self.crystals.extend(crystals);
        self.breath_clouds
            .append(&mut breath_clouds.into_iter().collect());
        self.tridents.extend(tridents);
        self.rockets.extend(rockets);
        self.ominous_spawners
            .append(&mut ominous_spawners.into_iter().collect());
        self.tnts.extend(tnts);
        let Memory {
            attachments,
            uuids,
            raw,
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
        self.persist.passenger_slots.extend(passenger_slots);
        self.persist.unsaved.extend(unsaved);
        self.persist.no_physics.extend(no_physics);
        self.persist.forced_meta.extend(forced_meta);
        self.persist.restored.extend(restored);
        self.died.extend(died);
        self.love_cause.extend(love_cause);
        self.last_hurt_by_player.extend(last_hurt_by_player);
        self.lead_killers.extend(lead_killers);
        self.portals.entities.extend(portal);
        self.end.gateways.extend(gateway);
        self.end.arrivals.extend(gateway_arrivals);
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
                Far::Leash { mob, uuid } => {
                    self.regions.crossing.leashes.insert(
                        mob,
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
        for parcel in tasks.take_parcels(id) {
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
            self.regions.tasks.parcel(dest, parcel);
        }
    }

    /// Where the entity `uuid` this game holds stands.
    pub(super) fn place_of_entity(&self, uuid: u128) -> Option<FarPlace> {
        let t = self.target_by_uuid(uuid)?;
        let position = self.target_position(t)?;
        Some(FarPlace {
            dim: self.dim,
            position,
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

    /// The references this game's mobs hold to entities in other regions, resolved as far as they can be this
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
        leashes.retain(|&mob, r| {
            if r.dim != dim {
                return true;
            }
            let Some(i) = self.mobs.iter().position(|m| m.id == mob && !m.removed) else {
                return false;
            };
            if self.mobs[i].extra.leash_pending.is_none() {
                // Resolved by the lead's own tick (`tick_leads`), or dropped.
                return false;
            }
            match self.poll_far(r, now) {
                // `tick_leads` ties it next tick.
                FarPoll::Here(_) => false,
                FarPoll::Waiting => true,
                FarPoll::There(place) => {
                    let m = &self.mobs[i];
                    let d = distance_sq(m.position, place.position);
                    let snap = horizon_client::mobs::leash::SNAP;
                    if place.dim == self.dim && d <= snap * snap {
                        // Within the lead's reach: the mob goes to its holder's region, where the lead ties again.
                        self.regions
                            .crossing
                            .follow
                            .insert(mob, (place.position[0], place.position[2]));
                        true
                    } else {
                        // `Leashable.tickLeash`: a holder beyond the lead's reach, or in another level, breaks it.
                        let at = [m.position.x, m.position.y, m.position.z];
                        self.mobs.update(i, |m| m.extra.leash_pending = None);
                        self.drop_lead_item(at);
                        false
                    }
                }
                FarPoll::Gone => false,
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

    /// The UUID of the player who threw pearl `p` when another region's game holds them and the pearl has no
    /// connection to go by (it joined this game from a chunk or a file, with its thrower elsewhere).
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
    pub(super) fn send_far_pearl(&mut self, uuid: u128, to: horizon_core::geometry::Vec3) {
        let dim = self.dim;
        self.regions
            .tasks
            .entity(uuid, move |w| w.take_far_pearl(uuid, dim, to), None);
    }

    /// The pearl of the player `uuid` this game holds landed at `to` in level `dim`, in another game: as
    /// `ThrownEnderpearl.onHit` does for an owner it can take, 5% an endermite where they stood (when monsters
    /// spawn), 5 damage, and the teleport, handed on when `to` is another game's ground.
    fn take_far_pearl(&mut self, uuid: u128, dim: Dim, to: horizon_core::geometry::Vec3) {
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
                let Some(from) = g.player.as_ref().and_then(|pl| {
                    horizon_client::projectiles::owner_can_take_pearl(
                        !pl.health.dead_or_dying(),
                        g.sleeping.is_some(),
                    )
                    .then_some(pl.position)
                }) else {
                    return false;
                };
                if g.world.random.next_float() < 0.05
                    && g.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS)
                    && g.ui.difficulty != 0
                {
                    g.spawn_mob_raw("minecraft:endermite", [from.x, from.y, from.z], false);
                }
                g.hurt_player_by("minecraft:ender_pearl", 5.0);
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

    /// Whether the lead of mob `id` waits for its holder's region to answer: its pending lead is not dropped yet.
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
            let Some(kit) = self.take_player_kit(conn, dim) else {
                continue;
            };
            self.bind_lan_residents();
            self.regions.conns_dirty = true;
            log::debug!(
                "regions: player on connection {conn} goes through a portal to {}",
                trip.target.id()
            );
            self.regions.tasks.hand_off(super::region_tasks::HandOff {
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
            });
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
            self.regions
                .tasks
                .region(dest, move |w| w.give_arrivals(parcel));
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
        if self.end.arrivals.is_empty() {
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
        for arrival in std::mem::take(&mut self.end.arrivals) {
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
        self.end.arrivals = kept;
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
            self.regions.tasks.parcel(dest, parcel);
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
