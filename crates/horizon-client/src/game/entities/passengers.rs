//! Mobs riding mobs: boarding and dismounting, keeping riders on their
//! vehicles, the jockeys that spawn mounted (chicken jockeys, spider
//! jockeys, strider jockeys, zombie horsemen) and the skeleton horse trap.
//! Saving riders under `Passengers` lives in `persist.rs`.
use super::Game;
#[path = "passengers/mob_seating.rs"]
mod mob_seating;
use horizon_client::mobs::{Mob, Species, happy_ghast, riders};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource},
};
use std::collections::HashMap;

/// The mobs riding each vehicle, by the vehicle's id: their indices, in the mobs' order.
pub(super) type Riders = HashMap<u32, Vec<usize>>;

/// The seconds a skeleton horse trap waits for a player: 15 minutes.
const TRAP_LIFETIME: i32 = 18000;
/// `SkeletonTrapGoal`: a player this close springs the trap.
const TRAP_RANGE: f64 = 10.0;
/// Ticks of invulnerability the trap's riders and horses start with.
const TRAP_INVULNERABLE: i32 = 60;

fn trap_horse_scatter(random: &mut LegacyRandom) -> (f64, f64) {
    (random.triangle(0.0, 1.1485), random.triangle(0.0, 1.1485))
}

impl Game<'_> {
    /// `Entity.setRemoved` can run after handle retirement but before the
    /// boat slot goes away. Capture its height before callbacks can move it.
    pub(super) fn dismount_killed_boat(&mut self, id: u32) {
        if let Some(boat) = self.boat_object(id) {
            self.dismount_removed_passengers(id, Some(boat.position.y));
        }
    }

    /// `Entity.setRemoved` for the actual cart, including a retained one.
    pub(super) fn dismount_killed_cart(&mut self, id: u32) {
        if let Some(cart) = self.cart_object(id) {
            self.dismount_removed_passengers(id, Some(cart.position.y));
        }
    }

    /// `Minecart.activateMinecart`: dismount from the cart at its position
    /// on the rail, not from its stored copy at the start of the tick.
    pub(super) fn dismount_cart_mob_at(&mut self, rider: u32, cart: &super::minecarts::Minecart) {
        if self
            .mob_object(rider)
            .is_some_and(|mob| !mob.removed && mob.extra.mount == Some(cart.id))
        {
            self.dismount_mob_from_cart(rider, cart);
        }
    }

    /// `LivingEntity.stopRiding` for an armor stand: off the vehicle's list,
    /// then `dismountVehicle`. A stand on a removed vehicle, or on one in a
    /// portal block, goes to the free position nearest to its own; one on a
    /// live vehicle goes where the vehicle lets its passengers off. `cart` is
    /// the vehicle when a minecart tick has lent it out, and `removed_y` the
    /// height of one that is already gone.
    pub(in crate::game) fn dismount_stand(
        &mut self,
        id: u32,
        cart: Option<&super::minecarts::Minecart>,
        removed_y: Option<f64>,
    ) {
        let vehicle_of = |game: &Self| {
            let stand = game.armor_stands.iter().find(|stand| stand.id == id)?;
            stand.vehicle
        };
        let Some(vehicle) = vehicle_of(self) else {
            return;
        };
        // A mod can keep the stand on, or move it while it hears of this.
        if !self.native_mob_may_ride(id, vehicle, false) || vehicle_of(self) != Some(vehicle) {
            return;
        }
        let Some(stand) = self.armor_stands.iter().find(|stand| stand.id == id) else {
            return;
        };
        let removed_y = removed_y.or_else(|| {
            cart.is_none()
                .then(|| self.removed_vehicle_y(vehicle))
                .flatten()
        });
        let in_portal = || {
            let at = match cart {
                Some(cart) => cart.position,
                None => {
                    let target = self.level_entity(vehicle as i32)?;
                    let [x, y, z] = self.target_position(target)?;
                    Vec3::new(x, y, z)
                }
            };
            let pos = [at.x, at.y, at.z].map(|v| v.floor() as i32);
            self.named_block_in_tag("minecraft:portals", &self.block_name(pos))
                .then_some(at.y)
        };
        let at = if let Some(y) = removed_y.or_else(in_portal) {
            let [width, height, _] = stand.dims().map(f64::from);
            self.removed_vehicle_dismount_point(stand.position, width, height, y)
        } else {
            self.stand_dismount_location(stand, vehicle, cart)
                .unwrap_or(stand.position)
        };
        self.unlink_passenger(id);
        // `HappyGhast.removePassenger` for the rider getting off.
        self.happy_ghast_passenger_left(vehicle);
        if let Some(stand) = self.armor_stands.iter_mut().find(|stand| stand.id == id) {
            stand.position = at;
            stand.previous = at;
        }
        // `Entity.teleportTo` takes the stand's own passengers along.
        self.position_stand_riders(&[id]);
    }

    /// The height of a vehicle that is removed but still has passengers.
    pub(in crate::game) fn removed_vehicle_y(&self, vehicle: u32) -> Option<f64> {
        use super::commands::Target;
        if let Some(mob) = self.mob_object(vehicle).filter(|mob| mob.removed) {
            return Some(mob.position.y);
        }
        if let Some(removed) = self.persist.removed_vehicles.get(&vehicle) {
            return Some(removed.position().y);
        }
        self.persist
            .removals
            .iter()
            .chain(self.persist.destroying_vehicles.iter())
            .find_map(|target| match *target {
                Target::Boat(id) if id == vehicle => {
                    self.boats.iter().find(|b| b.id == id).map(|b| b.position.y)
                }
                Target::Cart(id) if id == vehicle => {
                    self.carts.iter().find(|c| c.id == id).map(|c| c.position.y)
                }
                Target::Stand(id) if id == vehicle => {
                    let stand = self.armor_stands.iter().find(|a| a.id == id);
                    stand.map(|a| a.position.y)
                }
                Target::Other(id) if id == vehicle => {
                    let other = self.others.iter().find(|o| o.id == id);
                    other.map(|o| o.position.y)
                }
                Target::Orb(id) if id == vehicle => {
                    self.orbs.iter().find(|o| o.id == id).map(|o| o.position.y)
                }
                _ => None,
            })
    }

    /// The armor stands on `vehicle`, which the seat list leaves out.
    pub(in crate::game) fn stands_riding(&self, vehicle: u32) -> Vec<u32> {
        self.armor_stands
            .iter()
            .filter(|stand| stand.vehicle == Some(vehicle))
            .map(|stand| stand.id)
            .collect()
    }

    /// Keep the actual removed object only while a passenger still refers to it.
    pub(super) fn retain_removed_vehicle(
        &mut self,
        id: u32,
        vehicle: super::persist::RemovedVehicle,
    ) {
        if self.riding == Some(id)
            || self.ridden_by_guest(id)
            || self.mob_rides(id)
            || self.general_riders(id).next().is_some()
        {
            vehicle.retire_attachment_registration();
            self.persist.removed_vehicles.insert(id, vehicle);
            self.score_destroyed_entities();
        }
    }

    pub(super) fn release_removed_vehicle(&mut self, id: u32) {
        if self.persist.removed_vehicles.contains_key(&id)
            && self.riding != Some(id)
            && !self.ridden_by_guest(id)
            && !self.mob_rides(id)
            && self.general_riders(id).next().is_none()
        {
            self.persist.removed_vehicles.remove(&id);
            self.forget_entity(id);
        }
    }

    /// Resident passengers below an object that never joined cannot be reached
    /// by ServerLevel's recursive passenger tick. Empty on the normal path.
    pub(super) fn mobs_below_off_level(&self) -> std::collections::HashSet<u32> {
        if self.persist.off_level.is_empty() {
            return Default::default();
        }
        let mounts: HashMap<_, _> = self.mob_objects().map(|m| (m.id, m.extra.mount)).collect();
        self.mobs
            .iter()
            .filter_map(|m| {
                let mut mount = m.extra.mount;
                for _ in 0..mounts.len() {
                    let id = mount?;
                    if self.persist.off_level.contains_key(&id) {
                        return Some(m.id);
                    }
                    mount = mounts.get(&id).copied().flatten();
                }
                None
            })
            .collect()
    }

    /// `Entity.startRiding` for two mobs.
    pub(super) fn mount_mob(&mut self, rider: u32, vehicle: u32) {
        self.try_mount_mob(rider, vehicle);
    }
    /// `Entity.startRiding` for two mobs: false when a mod canceled it.
    pub(super) fn try_mount_mob(&mut self, rider: u32, vehicle: u32) -> bool {
        let vehicle = if self.boats.iter().any(|b| b.id == vehicle) {
            super::commands::Target::Boat(vehicle)
        } else if self.carts.iter().any(|c| c.id == vehicle) {
            super::commands::Target::Cart(vehicle)
        } else {
            super::commands::Target::Mob(vehicle)
        };
        self.start_riding_target(super::commands::Target::Mob(rider), vehicle, true)
    }
    /// `Mob.startRiding` from a brain event. Check the actual seat at
    /// the top of a piglin stack, including non-mob occupants.
    pub(super) fn start_riding_mob(&mut self, rider: u32, vehicle: u32) -> bool {
        let Some(vehicle) = riders::riding_target(&mut self.mobs, rider, vehicle) else {
            return false;
        };
        let Some(mob) = self.mobs.iter().find(|m| m.id == vehicle && !m.removed) else {
            return false;
        };
        let aboard = self.seat_counts(vehicle).0;
        if !riders::can_add_passenger(mob, aboard) {
            return false;
        }
        // `HappyGhast.addPassenger`: the goggles go down for the first rider
        // aboard, before it joins. The event is made now (the rider is not
        // linked yet) and played only if the boarding succeeds.
        let down = if aboard == 0 && mob.species() == Species::HappyGhast {
            happy_ghast::goggles(true, mob)
        } else {
            None
        };
        riders::link(&mut self.mobs, rider, vehicle);
        let _ = self.handle_mob_events_reusable(&mut down.into_iter().collect::<Vec<_>>());
        self.seat_mob(rider);
        self.boarded_mob(rider, vehicle);
        true
    }
    /// The tail of `Mob.startRiding` for a mob that boarded: `startRiding`'s
    /// `sendEventAndTriggers` (the server players already on the vehicle),
    /// then `Mob.startRiding`'s `dropLeash()`.
    fn boarded_mob(&mut self, rider: u32, vehicle: u32) {
        self.note_started_riding(vehicle);
        self.break_leash(rider, true, false);
    }
    /// Riders sit on their vehicles (`Entity.positionRider`), mobs or boats,
    /// and let go when the vehicle dies or is gone.
    pub(super) fn sync_riders(&mut self) {
        if !self.persist.off_level.is_empty() || !self.persist.removed_vehicles.is_empty() {
            self.sync_retained_riders();
            self.position_riders();
            if self.remote.is_none() {
                self.position_saved_passengers();
            }
            if !self.persist.removed_vehicles.is_empty()
                || self
                    .persist
                    .off_level
                    .values()
                    .any(crate::game::persist::OffLevel::is_removed)
            {
                // Keep a removed vehicle only while cancellation leaves actual
                // references to it; completed dismounts release its ownership.
                self.prune_entity_memory();
            }
            return;
        }
        // Entity.baseTick.
        let cooldown_done = &self.creatures.boarding_cooldown_done;
        for m in &mut self.mobs {
            if !cooldown_done.contains(&m.id) && m.extra.boarding_cooldown > 0 {
                m.extra.boarding_cooldown -= 1;
            }
        }
        let boats: std::collections::HashSet<u32> = self.boats.iter().map(|b| b.id).collect();
        let carts: std::collections::HashSet<u32> = self.carts.iter().map(|c| c.id).collect();
        let cushions: std::collections::HashSet<u32> = self.cushions.iter().map(|c| c.id).collect();
        // Index primed TNT only when a live mob has a mount that
        // is neither a boat nor a cart.
        let tnts = std::cell::LazyCell::new(|| {
            self.tnts
                .iter()
                .map(|t| t.id)
                .filter(|&id| id != 0)
                .collect::<std::collections::HashSet<_>>()
        });
        let index: HashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
        let mut riding: HashMap<u32, (i64, u32)> = HashMap::new();
        for i in 0..self.mobs.len() {
            let Some(v) = self.mobs[i].extra.mount else {
                continue;
            };
            // Not a text display: a server's display mounts come through
            // `remote_set_passengers`, which seats them in `position_riders`.
            let valid = !self.mobs[i].removed
                && (boats.contains(&v)
                    || carts.contains(&v)
                    || tnts.contains(&v)
                    || cushions.contains(&v)
                    || self.seat(v).is_some()
                    || self.passenger_present(v)
                    || index.get(&v).is_some_and(|&j| !self.mobs[j].removed));
            if valid {
                let place = (self.mobs[i].extra.vehicle_order, self.mobs[i].id);
                riding
                    .entry(v)
                    .and_modify(|first| *first = (*first).min(place))
                    .or_insert(place);
            } else {
                let m = &mut self.mobs[i];
                m.extra.mount = None;
                m.extra.passenger = false;
                if !m.removed && self.remote.is_none() {
                    // Off its vehicle where it sat: a shulker centres on its block.
                    let at = horizon_client::mobs::shulker::server_dismount_pos(m, m.position);
                    m.position = at;
                    m.previous = at;
                }
            }
        }
        riding.retain(|&vehicle, (order, _)| self.mob_can_lead_seats(vehicle, *order));
        for m in &mut self.mobs {
            m.extra.rider = riding.get(&m.id).map(|&(_, id)| id);
        }
        self.note_mob_passengers();
        self.position_riders();
        if self.remote.is_none() {
            self.position_saved_passengers();
        }
    }
    /// `BodyRotationControl.notCarryingMobPassengers` for each mob: is its first passenger
    /// (`getFirstPassenger`) a `Mob`? A server seats a player ahead of any first passenger that is
    /// no player (`Entity.addPassenger`), so a vehicle a player rides is never held; otherwise the
    /// first is `extra.rider`.
    fn note_mob_passengers(&mut self) {
        let dimension = self.dim.id();
        let players: std::collections::HashSet<u32> = self
            .lan
            .iter()
            .flat_map(|h| h.hub.guests.iter())
            .filter(|g| g.placed && g.dimension == dimension)
            .filter_map(|g| g.vehicle)
            .chain(self.riding.filter(|_| self.player.is_some()))
            .collect();
        // Retained passengers too: a resident vehicle's first rider may be off level.
        let mobs: std::collections::HashSet<u32> = self
            .mob_objects()
            .filter(|m| m.extra.mount.is_some() && riders::is_mob(m))
            .map(|m| m.id)
            .collect();
        for m in &mut self.mobs {
            m.ai.body.mob_passenger = !players.contains(&m.id)
                && m.extra.rider.is_some_and(|rider| mobs.contains(&rider));
        }
    }
    fn sync_retained_riders(&mut self) {
        let invalid: Vec<_> = self
            .mob_objects()
            .filter_map(|m| {
                let v = m.extra.mount?;
                // Removed vehicles are retried only in the passenger's own
                // eligible entity tick, after its cancellable Pre event.
                if self.persist.removed_vehicles.contains_key(&v) {
                    return None;
                }
                let valid = !m.removed
                    && (self.mob_object(v).is_some_and(|m| !m.removed)
                        || self.boat_object(v).is_some()
                        || self.cart_object(v).is_some()
                        || self.cushions.iter().any(|c| c.id == v)
                        || self.tnts.iter().any(|t| t.id == v && v != 0)
                        || self.seat(v).is_some()
                        || self.passenger_present(v));
                (!valid).then_some((m.id, v))
            })
            .collect();
        for (id, vehicle) in invalid {
            if self.mob_object(id).and_then(|m| m.extra.mount) != Some(vehicle) {
                continue;
            }
            // Dismount supplies positioning, descendant snapping and the
            // cancellable mount hook. Never overwrite its post-callback edge.
            self.dismount_mob(id);
        }
        let mut first: HashMap<u32, (i64, u32)> = HashMap::new();
        for m in self.mob_objects() {
            if let Some(v) = m.extra.mount {
                let place = (m.extra.vehicle_order, m.id);
                first
                    .entry(v)
                    .and_modify(|p| *p = (*p).min(place))
                    .or_insert(place);
            }
        }
        first.retain(|&vehicle, (order, _)| self.mob_can_lead_seats(vehicle, *order));
        let ids: Vec<_> = self.mob_objects().map(|m| m.id).collect();
        for id in ids {
            self.mob_object_mut(id).unwrap().extra.rider = first.get(&id).map(|&(_, id)| id);
        }
        self.note_mob_passengers();
        let blocked = self.mobs_below_off_level();
        let cooldown_done = &self.creatures.boarding_cooldown_done;
        for m in &mut self.mobs {
            if !blocked.contains(&m.id)
                && !cooldown_done.contains(&m.id)
                && m.extra.boarding_cooldown > 0
            {
                m.extra.boarding_cooldown -= 1;
            }
        }
    }

    /// The vehicle's attachment for this passenger's actual place in getPassengers.
    /// Shared by ordinary positioning and Entity.teleportPassengers after dismount.
    pub(super) fn mob_passenger_attachment(
        vehicle: &horizon_client::mobs::Mob,
        rider: &horizon_client::mobs::Mob,
        seat: usize,
        count: usize,
    ) -> [f64; 3] {
        if horizon_client::mobs::camel::is_camel(vehicle.species()) {
            horizon_client::mobs::camel::passenger_attachment_at(
                vehicle,
                seat,
                count,
                horizon_client::mobs::drops::is_animal(rider.species()),
            )
        } else {
            riders::passenger_attachment_at(vehicle, seat)
        }
    }

    /// `ServerLevel.tickPassenger` eligibility for resident mob passengers:
    /// a passenger's `rideTick` runs only inside its root vehicle's tick, and
    /// only while every link of the chain is in an entity-ticking chunk (the
    /// passenger itself included). A piston can push a passenger out of a
    /// lazy vehicle's chunk without dismounting it: the passenger then keeps
    /// its displaced place and does not tick until the vehicle ticks again.
    /// A vehicle that ticked this tick (a cart or boat that crossed out of
    /// range on its own tick, or a mob in `just_ticked`) still seats its
    /// riders on the far side, as vanilla's `tickNonPassenger` finishes the
    /// tick it started. Vehicles with no resident object (players, who
    /// always tick, removed vehicles, retained off-level objects) never
    /// freeze a rider here: their own paths own them. A remote client seats
    /// the riders of the vehicles it tracks itself, so it never freezes.
    pub(super) fn lazy_vehicle_passengers(
        &self,
        just_ticked: &horizon_client::fast_hash::FxHashSet<u32>,
    ) -> std::collections::HashSet<u32> {
        if self.remote.is_some() {
            return Default::default();
        }
        // The set only ever holds resident mounted mobs, so with none
        // mounted (the common case: thousands of entities, no riders)
        // there is nothing to freeze. Skip both maps entirely. Callers
        // probing the set with non-mob or off-level parent ids from saved
        // passenger trees never matched those either way.
        let mounted = self.mobs.iter().filter(|m| m.extra.mount.is_some()).count();
        if mounted == 0 {
            return Default::default();
        }
        let ticking = self.entity_ticking_area();
        let mut lazy = std::collections::HashSet::new();
        // Resolving each chain on demand scans the resident vecs, once per
        // distinct vehicle on it, instead of hashing every entity. That
        // wins while mounts are few; crowded vehicles keep the maps.
        if mounted <= 32 {
            let mut mob_cache: horizon_client::fast_hash::FxHashMap<
                u32,
                Option<(Vec3, Option<u32>, bool)>,
            > = horizon_client::fast_hash::FxHashMap::default();
            let mut vehicle_cache: horizon_client::fast_hash::FxHashMap<u32, Option<(Vec3, bool)>> =
                horizon_client::fast_hash::FxHashMap::default();
            // The full maps below keep, per id, the last mob, cart and boat
            // and the first of every other carrier kind (boats over carts);
            // these scans keep that precedence while touching only the
            // carrier ids a mount actually references.
            let mut mob_lookup = |id: u32| {
                if let Some(entry) = mob_cache.get(&id) {
                    return *entry;
                }
                let entry = self
                    .mobs
                    .iter()
                    .rev()
                    .find(|m| m.id == id)
                    .map(|m| (m.position, m.extra.mount, m.removed));
                mob_cache.insert(id, entry);
                entry
            };
            let mut vehicle_lookup = |id: u32| {
                if let Some(entry) = vehicle_cache.get(&id) {
                    return *entry;
                }
                let entry = self
                    .boats
                    .iter()
                    .rev()
                    .find(|b| b.id == id)
                    .map(|b| (b.position, b.last_tick == Some(self.ticks)))
                    .or_else(|| {
                        self.carts
                            .iter()
                            .rev()
                            .find(|c| c.id == id)
                            .map(|c| (c.position, c.last_tick == Some(self.ticks)))
                    })
                    .or_else(|| {
                        self.tnts
                            .iter()
                            .find(|t| t.id == id)
                            .map(|t| (t.position, false))
                    })
                    .or_else(|| {
                        self.cushions
                            .iter()
                            .find(|c| c.id == id)
                            .map(|c| (c.position, false))
                    })
                    .or_else(|| {
                        self.armor_stands
                            .iter()
                            .find(|a| a.id == id)
                            .map(|a| (a.position, false))
                    })
                    .or_else(|| {
                        self.others
                            .iter()
                            .find(|o| o.id == id)
                            .map(|o| (o.position, false))
                    })
                    .or_else(|| {
                        self.text_displays.get(&(id as i32)).map(|d| {
                            let p = d.position();
                            (Vec3::new(p.x, p.y, p.z), false)
                        })
                    })
                    .or_else(|| {
                        self.interactions
                            .get(&(id as i32))
                            .map(|i| (i.position, false))
                    });
                vehicle_cache.insert(id, entry);
                entry
            };
            for m in &self.mobs {
                if m.extra.mount.is_some()
                    && !self.passenger_chain_ticks_with(
                        m.id,
                        &mut mob_lookup,
                        &mut vehicle_lookup,
                        &ticking,
                        just_ticked,
                    )
                {
                    lazy.insert(m.id);
                }
            }
        } else {
            // Resident mob vehicles by id: (position, mount, removed).
            let mut mobs: horizon_client::fast_hash::FxHashMap<u32, (Vec3, Option<u32>, bool)> =
                horizon_client::fast_hash::FxHashMap::with_capacity_and_hasher(
                    self.mobs.len(),
                    Default::default(),
                );
            for m in &self.mobs {
                mobs.insert(m.id, (m.position, m.extra.mount, m.removed));
            }
            // Resident non-mob vehicles by id: (position, ticked this tick).
            let mut vehicles: horizon_client::fast_hash::FxHashMap<u32, (Vec3, bool)> =
                horizon_client::fast_hash::FxHashMap::default();
            for c in &self.carts {
                vehicles.insert(c.id, (c.position, c.last_tick == Some(self.ticks)));
            }
            for b in &self.boats {
                vehicles.insert(b.id, (b.position, b.last_tick == Some(self.ticks)));
            }
            for t in &self.tnts {
                vehicles.entry(t.id).or_insert((t.position, false));
            }
            for c in &self.cushions {
                vehicles.entry(c.id).or_insert((c.position, false));
            }
            for a in &self.armor_stands {
                vehicles.entry(a.id).or_insert((a.position, false));
            }
            for o in &self.others {
                vehicles.entry(o.id).or_insert((o.position, false));
            }
            for (&id, d) in &self.text_displays {
                let p = d.position();
                vehicles
                    .entry(id as u32)
                    .or_insert((Vec3::new(p.x, p.y, p.z), false));
            }
            for (&id, i) in &self.interactions {
                vehicles.entry(id as u32).or_insert((i.position, false));
            }
            for m in &self.mobs {
                if m.extra.mount.is_some()
                    && !self.passenger_chain_ticks(m.id, &mobs, &vehicles, &ticking, just_ticked)
                {
                    lazy.insert(m.id);
                }
            }
        }
        lazy
    }

    /// Whether the whole vehicle chain above mob `start` ticks this tick
    /// (see `lazy_vehicle_passengers`): the start mob and every mob vehicle
    /// in an entity-ticking chunk, up to a root vehicle that ticks (or that
    /// ticked this tick, or that no resident object answers for).
    fn passenger_chain_ticks(
        &self,
        start: u32,
        mobs: &horizon_client::fast_hash::FxHashMap<u32, (Vec3, Option<u32>, bool)>,
        vehicles: &horizon_client::fast_hash::FxHashMap<u32, (Vec3, bool)>,
        ticking: &impl Fn(i32, i32) -> bool,
        just_ticked: &horizon_client::fast_hash::FxHashSet<u32>,
    ) -> bool {
        let mut mob_lookup = |id: u32| mobs.get(&id).copied();
        let mut vehicle_lookup = |id: u32| vehicles.get(&id).copied();
        self.passenger_chain_ticks_with(
            start,
            &mut mob_lookup,
            &mut vehicle_lookup,
            ticking,
            just_ticked,
        )
    }

    /// `passenger_chain_ticks` over on-demand lookups instead of full maps.
    fn passenger_chain_ticks_with(
        &self,
        start: u32,
        mob_lookup: &mut impl FnMut(u32) -> Option<(Vec3, Option<u32>, bool)>,
        vehicle_lookup: &mut impl FnMut(u32) -> Option<(Vec3, bool)>,
        ticking: &impl Fn(i32, i32) -> bool,
        just_ticked: &horizon_client::fast_hash::FxHashSet<u32>,
    ) -> bool {
        let ticking_at = |p: Vec3| ticking(p.x.floor() as i32, p.z.floor() as i32);
        let Some((start_at, _, _)) = mob_lookup(start) else {
            return true;
        };
        if !ticking_at(start_at) {
            return false;
        }
        // The passenger node whose vehicle is next on the way to the root:
        // a mob, or a non-mob vehicle of a saved passenger tree.
        enum Node {
            Mob(u32),
            Vehicle(u32),
        }
        let mut node = Node::Mob(start);
        let mut seen = std::collections::HashSet::from([start]);
        loop {
            let vehicle = match &node {
                Node::Mob(id) => mob_lookup(*id).and_then(|m| m.1),
                Node::Vehicle(id) => self.passenger_object_vehicle(*id),
            };
            let Some(vehicle) = vehicle else {
                return true;
            };
            if let Some((pos, _, removed)) = mob_lookup(vehicle) {
                if removed || just_ticked.contains(&vehicle) {
                    return true;
                }
                if !ticking_at(pos) {
                    return false;
                }
                if !seen.insert(vehicle) {
                    return true;
                }
                node = Node::Mob(vehicle);
                continue;
            }
            let Some((pos, ticked)) = vehicle_lookup(vehicle) else {
                // A player (always ticking), a removed or retained vehicle:
                // their own paths decide, never this freeze.
                return true;
            };
            if ticked {
                return true;
            }
            if !ticking_at(pos) {
                return false;
            }
            if !seen.insert(vehicle) {
                return true;
            }
            node = Node::Vehicle(vehicle);
        }
    }

    /// A vehicle that has already ticked can seat its riders after leaving the ticking area.
    pub(in crate::game) fn mob_vehicle_is_lazy(
        &self,
        mob: &Mob,
        lazy_passengers: &std::collections::HashSet<u32>,
        entity_ticking: &impl Fn(i32, i32) -> bool,
    ) -> bool {
        !self.creatures.ticked.contains(&mob.id)
            && (lazy_passengers.contains(&mob.id)
                || !entity_ticking(mob.position.x.floor() as i32, mob.position.z.floor() as i32))
    }

    /// `Entity.positionRider` for every mob passenger: in its boat, then on
    /// its mob. A server's client places them itself too, as the server sends
    /// no passenger's position.
    pub(super) fn position_riders(&mut self) {
        let blocked = self.mobs_below_off_level();
        // Passengers of a lazy vehicle are not seated until it ticks again
        // (`ServerLevel.tickPassenger`): a piston-displaced rider keeps its
        // displaced place instead of snapping back to its vehicle.
        let lazy = self.lazy_vehicle_passengers(&self.creatures.ticked);
        // Every vehicle's riders in one pass over the mobs, not one pass per
        // boat, minecart and primed TNT. Seating moves the riders but changes
        // no one's vehicle, so it holds for all three.
        let mut riders = Riders::default();
        for (j, m) in self.mobs.iter().enumerate() {
            if blocked.contains(&m.id) || lazy.contains(&m.id) {
                continue;
            }
            if let Some(v) = m.extra.mount {
                riders.entry(v).or_default().push(j);
            }
        }
        self.seat_boat_mobs(&riders);
        self.seat_cart_mobs(&riders);
        if !riders.is_empty() {
            self.seat_tnt_mobs(&riders);
        }
        self.seat_cushion_mobs(&riders);
        self.seat_static_mobs(&riders);
        let index: HashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
        // A declared passenger can sit anywhere in a client's mob chains.
        // Its vehicle must already have this tick's position when it sits.
        if !self.position_remote_general_riders(&index) {
            // Riders of riders settle over a few passes.
            for _ in 0..3 {
                for i in 0..self.mobs.len() {
                    if blocked.contains(&self.mobs[i].id) || lazy.contains(&self.mobs[i].id) {
                        continue;
                    }
                    self.position_mob_rider(i, &index);
                }
            }
        }
        // Displays and interaction boxes riding anything the client tracks,
        // as NPC plugins put a name over a head or a model's bones on a
        // pivot: `Entity.rideTick` -> `positionRider`, the vehicle's passenger
        // attachment (the top of its box in its pose and scale) less the rider's own,
        // which is 0 for both (Display and Interaction are 0 by 0). On the
        // local player, the top of its box in its pose and scale
        // (`Avatar.POSES`).
        let me = self.remote.as_ref().map(|r| r.entity_id as u32);
        let own_seat = self.player.as_ref().map(|p| {
            p.position
                .add_vector(Vec3::new(0.0, f64::from(p.dimensions.height), 0.0))
        });
        // A rider of a rider settles over a few passes, as the mobs above.
        for _ in 0..3 {
            let mut vehicles: Vec<u32> = self
                .text_displays
                .values()
                .filter_map(|d| d.vehicle)
                .chain(self.interactions.values().filter_map(|i| i.vehicle))
                .collect();
            vehicles.sort_unstable();
            vehicles.dedup();
            let seats: HashMap<u32, glam::DVec3> = vehicles
                .into_iter()
                .filter_map(|v| {
                    self.passenger_riding_position(v, me, own_seat, &index)
                        .map(|at| (v, at))
                })
                .collect();
            for display in self.text_displays.values_mut() {
                if let Some(at) = display.vehicle.and_then(|v| seats.get(&v)) {
                    display.ride(*at);
                }
            }
            for interaction in self.interactions.values_mut() {
                if let Some(at) = interaction.vehicle.and_then(|v| seats.get(&v)) {
                    interaction.ride_to(*at);
                }
            }
        }
        // Armor stands riding a mob (a server's name tag hologram): seated
        // like the displays above, so the name follows its vehicle instead of
        // staying where the stand spawned. The stand's own vehicle attachment
        // is the default 0, so its feet sit on the seat. The seat at the
        // start of the tick too (`commonTick` runs before `rideTick`), so the
        // stand is drawn between the two even while the level is frozen and
        // its vehicle is not. Those riding the local player are seated after
        // its move (`seat_own_stands`).
        let entity_ticking = (self.remote.is_none() && !self.armor_stands.is_empty())
            .then(|| self.entity_ticking_area());
        for i in 0..self.armor_stands.len() {
            let Some(vehicle) = self.armor_stands[i].vehicle else {
                continue;
            };
            // In `ServerLevel.tickPassenger`, a lazy mob vehicle does not seat its riders.
            if let Some(ticking) = &entity_ticking
                && index
                    .get(&vehicle)
                    .is_some_and(|&j| self.mob_vehicle_is_lazy(&self.mobs[j], &lazy, ticking))
            {
                continue;
            }
            let Some(at) = self.passenger_riding_position(vehicle, me, own_seat, &index) else {
                continue;
            };
            let before = index
                .get(&vehicle)
                .map(|&j| {
                    let v = &self.mobs[j];
                    riders::seat(
                        riders::passenger_attachment(v),
                        0.0,
                        v.previous,
                        v.previous_yaw,
                    )
                })
                .unwrap_or(self.armor_stands[i].previous);
            let at = Vec3::new(at.x, at.y, at.z);
            // `Entity.rideTick` clears the motion before the stand's own tick,
            // not after it: a server's stand keeps what its travel left.
            let client = self.remote.is_some();
            let stand = &mut self.armor_stands[i];
            stand.position = at;
            stand.previous = before;
            if client {
                stand.velocity = Vec3::ZERO;
            }
        }
    }

    /// `Entity.positionRider` for the passengers rooted on the armor stands
    /// in `moved`, the stands `tick_world`'s late pass travelled after this
    /// tick's seating: their riders would otherwise sit where the stand
    /// stood. Only passengers of those stands (and of passengers seated
    /// here, outward) are re-seated, with the same static-seat and
    /// mob-seat steps `position_riders` uses for them. The boat, cart, TNT
    /// and cushion seats are not run again: `seat_boat_mobs` turns a boat
    /// rider's head by the boat's rotation delta on every call, so a second
    /// full seating pass would apply that delta twice.
    pub(super) fn position_stand_riders(&mut self, moved: &[u32]) {
        if moved.is_empty() {
            return;
        }
        let blocked = self.mobs_below_off_level();
        let lazy = self.lazy_vehicle_passengers(&self.creatures.ticked);
        let index: HashMap<u32, usize> = self
            .mobs
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
        let me = self.remote.as_ref().map(|r| r.entity_id as u32);
        let own_seat = self.player.as_ref().map(|p| {
            p.position
                .add_vector(Vec3::new(0.0, f64::from(p.dimensions.height), 0.0))
        });
        // The vehicles whose passengers are still to seat, starting from the
        // moved stands; each round seats one frontier of passengers and
        // roots the next on them.
        let mut rooted: std::collections::HashSet<u32> = moved.iter().copied().collect();
        let mut seated: std::collections::HashSet<u32> = std::collections::HashSet::new();
        loop {
            let mut frontier: Vec<u32> = Vec::new();
            // Mob riders of rooted vehicles, seated as in `position_riders`.
            let mut riding = Riders::default();
            for (j, m) in self.mobs.iter().enumerate() {
                if let Some(v) = m.extra.mount
                    && rooted.contains(&v)
                    && !blocked.contains(&m.id)
                    && !lazy.contains(&m.id)
                    && seated.insert(m.id)
                {
                    riding.entry(v).or_default().push(j);
                    frontier.push(m.id);
                }
            }
            if !riding.is_empty() {
                self.seat_static_mobs(&riding);
                for &j in riding.values().flatten() {
                    self.position_mob_rider(j, &index);
                }
            }
            // The seats of the rooted vehicles the displays, interactions
            // and stands below ride, gathered before borrowing them mutably.
            let mut wanted: std::collections::HashSet<u32> = std::collections::HashSet::new();
            for d in self.text_displays.values() {
                if let Some(v) = d.vehicle
                    && rooted.contains(&v)
                {
                    wanted.insert(v);
                }
            }
            for i in self.interactions.values() {
                if let Some(v) = i.vehicle
                    && rooted.contains(&v)
                {
                    wanted.insert(v);
                }
            }
            for a in &self.armor_stands {
                if let Some(v) = a.vehicle
                    && rooted.contains(&v)
                {
                    wanted.insert(v);
                }
            }
            let seats: HashMap<u32, glam::DVec3> = wanted
                .into_iter()
                .filter_map(|v| {
                    self.passenger_riding_position(v, me, own_seat, &index)
                        .map(|at| (v, at))
                })
                .collect();
            for (&id, display) in self.text_displays.iter_mut() {
                if let Some(v) = display.vehicle
                    && rooted.contains(&v)
                    && seated.insert(id as u32)
                    && let Some(at) = seats.get(&v)
                {
                    display.ride(*at);
                    frontier.push(id as u32);
                }
            }
            for (&id, interaction) in self.interactions.iter_mut() {
                if let Some(v) = interaction.vehicle
                    && rooted.contains(&v)
                    && seated.insert(id as u32)
                    && let Some(at) = seats.get(&v)
                {
                    interaction.ride_to(*at);
                    frontier.push(id as u32);
                }
            }
            for i in 0..self.armor_stands.len() {
                let Some(v) = self.armor_stands[i].vehicle else {
                    continue;
                };
                if !rooted.contains(&v)
                    || !seated.insert(self.armor_stands[i].id)
                    || !seats.contains_key(&v)
                {
                    continue;
                }
                let before = index
                    .get(&v)
                    .map(|&j| {
                        let veh = &self.mobs[j];
                        riders::seat(
                            riders::passenger_attachment(veh),
                            0.0,
                            veh.previous,
                            veh.previous_yaw,
                        )
                    })
                    .unwrap_or(self.armor_stands[i].previous);
                let at = seats[&v];
                let client = self.remote.is_some();
                let stand = &mut self.armor_stands[i];
                stand.position = Vec3::new(at.x, at.y, at.z);
                stand.previous = before;
                if client {
                    stand.velocity = Vec3::ZERO;
                }
                frontier.push(stand.id);
            }
            if frontier.is_empty() {
                break;
            }
            rooted.extend(frontier);
        }
    }

    /// Armor stands riding the local player, on the top of its box. Vanilla
    /// ticks the player (`tickNonPassenger`) before its passengers
    /// (`tickPassenger` -> `positionRider`), so a rider's `xo` and `x` are the
    /// seats before and after the same move: call this after the player's.
    pub(super) fn seat_own_stands(&mut self) {
        let (Some(me), Some(p)) = (
            self.remote.as_ref().map(|r| r.entity_id as u32),
            self.player.as_ref(),
        ) else {
            return;
        };
        let up = Vec3::new(0.0, f64::from(p.dimensions.height), 0.0);
        let (at, before) = (
            p.position.add_vector(up),
            self.previous_position.add_vector(up),
        );
        for stand in self
            .armor_stands
            .iter_mut()
            .filter(|a| a.vehicle == Some(me))
        {
            stand.position = at;
            stand.previous = before;
            stand.velocity = Vec3::ZERO;
        }
    }

    /// A vehicle whose `seat_*_mobs` pass places its mob riders itself.
    fn seats_own_riders(&self, vehicle: u32) -> bool {
        self.boats.iter().any(|b| b.id == vehicle)
            || self.carts.iter().any(|c| c.id == vehicle)
            || self.cushions.iter().any(|c| c.id == vehicle)
            || self.tnts.iter().any(|t| t.id == vehicle && t.id != 0)
    }

    /// `Entity.getPassengerRidingPosition` of a vehicle: where the feet of a
    /// passenger whose own vehicle attachment is 0 land.
    pub(super) fn passenger_riding_position(
        &self,
        vehicle: u32,
        me: Option<u32>,
        own_seat: Option<Vec3>,
        index: &HashMap<u32, usize>,
    ) -> Option<glam::DVec3> {
        self.passenger_riding_position_inner(vehicle, me, own_seat, index, &mut Vec::new())
    }

    fn passenger_riding_position_inner(
        &self,
        vehicle: u32,
        me: Option<u32>,
        own_seat: Option<Vec3>,
        index: &HashMap<u32, usize>,
        path: &mut Vec<u32>,
    ) -> Option<glam::DVec3> {
        if path.len() >= 64 || path.contains(&vehicle) {
            return None;
        }
        path.push(vehicle);
        if Some(vehicle) == me {
            let at = own_seat?;
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(v) = index
            .get(&vehicle)
            .map(|&j| &self.mobs[j])
            .or_else(|| self.mobs.iter().find(|m| m.id == vehicle))
        {
            let at = riders::seat(riders::passenger_attachment(v), 0.0, v.position, v.yaw);
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(d) = self.text_displays.get(&(vehicle as i32)) {
            return if let Some(parent) = d.vehicle {
                self.passenger_riding_position_inner(parent, me, own_seat, index, path)
            } else {
                Some(d.position())
            };
        }
        if let Some(i) = self.interactions.get(&(vehicle as i32)) {
            // `Interaction.getDimensions`: the passenger point is the height it was sent above
            // its feet, below them for the negative one a server lowers a seat with.
            let at = if let Some(parent) = i.vehicle {
                self.passenger_riding_position_inner(parent, me, own_seat, index, path)?
            } else {
                glam::DVec3::new(i.position.x, i.position.y, i.position.z)
            };
            return Some(at + glam::DVec3::Y * f64::from(i.seat_height));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == vehicle) {
            let count = self.boat_passengers(vehicle).max(1);
            let at = b.seat(0, count, false, 0.0, false);
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(c) = self.carts.iter().find(|c| c.id == vehicle) {
            let at = c.position.add_vector(Vec3::new(
                0.0,
                horizon_gameplay::minecarts::PASSENGER_Y,
                0.0,
            ));
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(a) = self.armor_stands.iter().find(|a| a.id == vehicle) {
            let height = a.seat_height();
            let at = if let Some(parent) = a.vehicle {
                self.passenger_riding_position_inner(parent, me, own_seat, index, path)?
            } else {
                glam::DVec3::new(a.position.x, a.position.y, a.position.z)
            };
            return Some(at + glam::DVec3::Y * height);
        }
        if self.remote.is_none()
            && let Some(seat) = self.player_vehicle_seat(vehicle)
        {
            let at = seat.dismount();
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if self.remote.is_none() {
            let bounds = self.local_passenger_vehicle_bounds(vehicle)?;
            let target = self.level_entity(vehicle as i32)?;
            let at = self.target_position(target)?;
            return Some(glam::DVec3::new(at[0], bounds.max_position().y, at[2]));
        }
        // Any other tracked entity carries its passengers at its type's height
        // (`EntityDimensions.scalable`): 0.25 on a dropped item, 0.5 on an area effect
        // cloud, and ModelEngine parks a model's pivot half a block below its feet for
        // exactly that.
        let remote = self.remote.as_ref()?;
        // General rows have already followed their packet seat, including
        // a second boat/camel seat and any declared vehicles below them.
        if remote.general_entities.shown(vehicle as i32).is_some()
            || self.general_row(vehicle).is_some()
        {
            let at = self.seat(vehicle)?.dismount();
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        let (kind, position) = remote.tracked(vehicle as i32)?;
        let position = if let Some(seat) = remote.passenger_vehicles.get(&vehicle) {
            let at =
                self.passenger_riding_position_inner(seat.vehicle, me, own_seat, index, path)?;
            [at.x, at.y, at.z]
        } else {
            // A thrown item falls on its own between the server's packets.
            let live = self.camera_entities().view(vehicle);
            live.map_or(position, |entity| entity.position)
        };
        let height = super::entity_type_rows::entity_type_rows(&self.options.resources)
            .dimensions(kind)
            .map_or(0.0, |[_, height, _]| {
                super::seats::passenger_height(kind, f64::from(height))
            });
        Some(glam::DVec3::from_array(position) + glam::DVec3::Y * height)
    }

    /// `SkeletonHorse.customServerAiStep` and `SkeletonTrapGoal`: a trap
    /// horse is a trap for fifteen minutes; a player within ten blocks springs
    /// it.
    pub(super) fn tick_skeleton_traps(&mut self) {
        // `Level.hasNearbyAlivePlayer`: alive, not a spectator, in the level.
        let players: Vec<_> = self
            .level_players()
            .into_iter()
            .filter(|p| p.alive && !p.spectator)
            .map(|p| p.position)
            .collect();
        let mut sprung = Vec::new();
        let blocked = self.mobs_below_off_level();
        for m in &mut self.mobs {
            if blocked.contains(&m.id) {
                continue;
            }
            if m.species() != Species::SkeletonHorse || !m.extra.trap || !m.alive() {
                continue;
            }
            if !m.persistent {
                m.extra.trap_time += 1;
                if m.extra.trap_time > TRAP_LIFETIME {
                    m.removed = true;
                    continue;
                }
            }
            if players
                .iter()
                .any(|&p| m.distance_sqr(p) < TRAP_RANGE * TRAP_RANGE)
            {
                sprung.push(m.id);
            }
        }
        for id in sprung {
            self.spring_skeleton_trap(id);
        }
    }
    fn spring_skeleton_trap(&mut self, id: u32) {
        let Some(horse) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        horse.extra.trap = false;
        horse.extra.tame = true;
        let was_baby = horse.is_baby();
        horse.extra.age = 0;
        if was_baby {
            self.leave_outgrown_boat(id);
        }
        let Some(horse) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let at = [horse.position.x, horse.position.y, horse.position.z];
        self.spawn_bolt(at, true);
        let Some(skeleton) = self.trap_skeleton(at) else {
            return;
        };
        self.mount_mob(skeleton, id);
        for _ in 0..3 {
            let Some(other) = self.spawn_mob(
                "minecraft:skeleton_horse",
                at,
                true,
                super::creatures::SpawnSite::Finalizing(
                    horizon_client::mobs::spawn_rules::Reason::Triggered,
                ),
            ) else {
                continue;
            };
            if let Some(h) = self.mobs.iter_mut().find(|m| m.id == other) {
                h.invulnerable_time = TRAP_INVULNERABLE;
                h.extra.tame = true;
                h.extra.age = 0;
            }
            if let Some(rider) = self.trap_skeleton(at) {
                self.mount_mob(rider, other);
                let Some(horse) = self.mobs.iter_mut().find(|m| m.id == id) else {
                    continue;
                };
                let (dx, dz) = trap_horse_scatter(&mut horse.random);
                if let Some(h) = self.mobs.iter_mut().find(|m| m.id == other) {
                    h.velocity = Vec3::new(h.velocity.x + dx, h.velocity.y, h.velocity.z + dz);
                }
            }
        }
    }
    /// `SkeletonTrapGoal.createSkeleton`: an iron helmet unless it already
    /// has a helm.
    fn trap_skeleton(&mut self, at: [f64; 3]) -> Option<u32> {
        let id = self.spawn_mob(
            "minecraft:skeleton",
            at,
            true,
            super::creatures::SpawnSite::Finalizing(
                horizon_client::mobs::spawn_rules::Reason::Triggered,
            ),
        )?;
        let m = self.mobs.iter_mut().find(|m| m.id == id)?;
        m.invulnerable_time = TRAP_INVULNERABLE;
        if m.extra.head_id().is_none() {
            m.extra.set_slot_id(
                horizon_items::equipment::HEAD,
                Some("minecraft:iron_helmet".into()),
            );
        }
        let special = self.local_difficulty(at).special();
        // `SkeletonTrapGoal.enchant` first empties both slots' enchantments,
        // so the provider's picks replace the finalize rolls, not stack on
        // them.
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            for slot in [
                horizon_client::mobs::finalize::MAINHAND,
                horizon_client::mobs::finalize::HEAD,
            ] {
                horizon_client::mobs::gear::set(
                    m,
                    horizon_client::mobs::finalize::gear_slot(slot),
                    Vec::new(),
                );
            }
        }
        // `SkeletonTrapGoal.enchant`: the weapon and the helmet, always.
        for slot in [
            horizon_client::mobs::finalize::MAINHAND,
            horizon_client::mobs::finalize::HEAD,
        ] {
            self.enchant_item(id, slot, special);
        }
        Some(id)
    }
}

#[cfg(test)]
#[path = "passengers/off_level_tests.rs"]
mod off_level_tests;

#[cfg(test)]
#[path = "passengers/nested_vehicle_discard_tests.rs"]
mod nested_vehicle_discard_tests;

#[cfg(test)]
#[path = "passengers/content_seat_tests.rs"]
mod content_seat_tests;

#[cfg(test)]
#[path = "passengers/trap_scatter_tests.rs"]
mod trap_scatter_tests;

#[cfg(test)]
mod lazy_passenger_tests {
    use super::*;

    fn ticking_neighborhood(game: &mut Game<'_>) {
        game.settings.simulation_distance = 4;
        game.settings.render_distance = 12;
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 200.0, 8.5))
                .unwrap(),
        );
        super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
            game,
            horizon_core::position::ChunkPos::new(0, 0),
        );
        game.update_chunk_tickets();
        assert!(game.entity_ticking_area()(8, 8));
        assert!(!game.entity_ticking_area()(136, 8));
    }

    fn pig(game: &Game<'_>, id: u32, at: Vec3, mount: Option<u32>) -> Mob {
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let mut mob = Mob::new(id, kind, at, 0.0);
        mob.extra.mount = mount;
        mob
    }

    #[test]
    #[ignore = "daily"]
    fn no_mounted_mobs_yield_no_lazy_passengers() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            ticking_neighborhood(game);
            let ticking = Vec3::new(8.5, 64.0, 8.5);
            let lazy_at = Vec3::new(136.5, 64.0, 8.5);
            game.mobs.push(pig(game, 301, ticking, None));
            game.mobs.push(pig(game, 302, lazy_at, None));
            // Carriers in lazy chunks alone freeze nobody: only a mounted
            // mob's chain is ever consulted.
            game.boats.push(super::super::boats::Boat::new(
                311,
                "oak".into(),
                lazy_at,
                0.0,
            ));
            game.carts.push(super::super::minecarts::Minecart::new(
                312,
                super::super::minecarts::CartKind::Rideable,
                lazy_at,
            ));
            let none_ticked: horizon_client::fast_hash::FxHashSet<u32> = Default::default();
            assert!(game.lazy_vehicle_passengers(&none_ticked).is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn lazy_chain_walks_mob_riders_to_their_root_vehicle() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            ticking_neighborhood(game);
            let ticking = Vec3::new(8.5, 64.0, 8.5);
            let lazy_at = Vec3::new(136.5, 64.0, 8.5);
            // Mob riding a mob riding a boat in a lazy chunk: both freeze.
            game.boats.push(super::super::boats::Boat::new(
                201,
                "oak".into(),
                lazy_at,
                0.0,
            ));
            game.mobs.push(pig(game, 202, ticking, Some(201)));
            game.mobs.push(pig(game, 203, ticking, Some(202)));
            // The same chain rooted on a ticking boat: neither freezes.
            game.boats.push(super::super::boats::Boat::new(
                211,
                "oak".into(),
                ticking,
                0.0,
            ));
            game.mobs.push(pig(game, 212, ticking, Some(211)));
            game.mobs.push(pig(game, 213, ticking, Some(212)));
            // A boat that ticked this tick seats its rider from the lazy side.
            let mut ticked_boat = super::super::boats::Boat::new(221, "oak".into(), lazy_at, 0.0);
            ticked_boat.last_tick = Some(game.ticks);
            game.boats.push(ticked_boat);
            game.mobs.push(pig(game, 222, ticking, Some(221)));
            // A mob vehicle in a lazy chunk freezes its rider, unless it
            // ticked this tick.
            game.mobs.push(pig(game, 232, lazy_at, None));
            game.mobs.push(pig(game, 233, ticking, Some(232)));
            // A rider in a lazy chunk freezes even under a ticking vehicle.
            game.mobs.push(pig(game, 243, lazy_at, Some(212)));

            let mut just_ticked: horizon_client::fast_hash::FxHashSet<u32> = Default::default();
            just_ticked.insert(232);
            assert_eq!(
                game.lazy_vehicle_passengers(&just_ticked),
                std::collections::HashSet::from([202, 203, 243])
            );
            let none_ticked: horizon_client::fast_hash::FxHashSet<u32> = Default::default();
            assert_eq!(
                game.lazy_vehicle_passengers(&none_ticked),
                std::collections::HashSet::from([202, 203, 233, 243])
            );
        });
    }

    /// `Entity.getPassengerRidingPosition`: a passenger sits at the top of its vehicle's box, an
    /// interaction's at the height it was sent (its feet before) and an armor stand's at its
    /// scale, and follows an item that falls on its own between the server's packets.
    #[test]
    #[ignore = "daily"]
    fn displays_ride_at_their_vehicles_height() {
        use super::super::native_client_session::tests::logged_client;
        use horizon_client::{entities::ItemEntity, items::ItemStack};
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::packets::play::{self, Clientbound as C};

        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _server = logged_client(game);
            let types = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type");
            let kinds = ["interaction", "armor_stand", "item", "item_display"]
                .map(|name| types.unwrap().id(&format!("minecraft:{name}")).unwrap());
            let vehicles = [(1, kinds[0]), (2, kinds[1]), (3, kinds[2])];
            let riders = [11, 12, 13].map(|id| (id, kinds[3]));
            for (id, kind) in vehicles.into_iter().chain(riders) {
                game.handle_packet(C::AddEntity(play::AddEntity {
                    id,
                    uuid: id as u128,
                    kind,
                    position: [1.5, 64.0, 2.5],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }))
                .unwrap();
            }
            for (vehicle, _) in vehicles {
                let passengers = vec![vehicle + 10];
                game.handle_packet(C::SetPassengers(play::SetPassengers {
                    vehicle,
                    passengers,
                }))
                .unwrap();
            }
            game.armor_stands[0].scale = 0.5;
            let fallen = Vec3::new(1.5, 62.0, 2.5);
            let stone = ItemStack::new("minecraft:stone", 1);
            game.dropped
                .push(ItemEntity::new(3, stone, fallen, Vec3::ZERO, 0.0));
            // Servers lower a seat with a negative height.
            for height in [0.0_f32, 1.5, -0.5] {
                if height != 0.0 {
                    let values = vec![(9, serializer::FLOAT, Value::Float(height))];
                    game.handle_packet(C::SetEntityData(play::SetEntityData { id: 1, values }))
                        .unwrap();
                }
                game.position_riders();
                let y = [11, 12, 13].map(|id| game.text_displays[&id].position().y);
                let stand = f64::from(1.975_f32 * 0.5);
                assert_eq!(y, [64.0 + f64::from(height), 64.0 + stand, 62.25]);
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mounted_mob_that_ticked_seats_its_stand_outside_the_ticking_area() {
        use horizon_client::entities::ArmorStand;

        crate::game::native_entity_refs::tests::with_game(|game| {
            ticking_neighborhood(game);
            let ticking = Vec3::new(8.5, 64.0, 8.5);
            let lazy_at = Vec3::new(136.5, 64.0, 8.5);
            game.boats.push(super::super::boats::Boat::new(
                201,
                "oak".into(),
                ticking,
                0.0,
            ));
            game.mobs.push(pig(game, 202, lazy_at, Some(201)));
            game.armor_stands.push(ArmorStand::new(203, ticking, 0.0));
            game.link_loaded_passenger(203, 202);

            game.position_riders();
            game.position_saved_passengers();
            assert_eq!(game.armor_stands[0].position, ticking);

            // Its rider tick already ran, after its boat's, before it passed out of range.
            let ticks = game.ticks;
            game.boats.update(0, |b| b.last_tick = Some(ticks));
            game.creatures.ticked.insert(202);
            let seat = Vec3::new(136.5, 64.0 + f64::from(0.86875_f32), 8.5);
            game.position_riders();
            assert_eq!(game.armor_stands[0].position, seat);

            game.armor_stands[0].position = ticking;
            game.position_saved_passengers();
            assert_eq!(game.armor_stands[0].position, seat);
        });
    }
}
