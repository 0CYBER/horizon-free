//! An index of the level's entities for the length of one entity save (`Game::entity_chunks`).
//!
//! Saving a chunk's entities asks, for every entity it writes, which mobs ride it, what it rides and which entity
//! has a UUID. Each of those questions walks every mob, boat, cart, off-level object, passenger slot and UUID the
//! level holds, so a save of `n` entities cost `n²`: seconds on a server holding a few thousand. While a save runs,
//! none of those lists changes (entities leave the level after their trees are found), so the answers are read
//! from this index, built once in one pass. The answers are the walks' own: where the index cannot tell (a UUID
//! given out during the save, two entities with one UUID, a list whose length changed), the walk runs as before.
use super::{Game, PassengerSlot};
use horizon_core::fast_hash::{FxHashMap, FxHashSet};

pub(in crate::game) struct SaveIndex {
    /// The lengths of the lists this was built from: a list that changed since makes the index unusable.
    lens: [usize; 6],
    roots: std::cell::RefCell<super::VehicleRoots>,
    /// The mobs of each mob id.
    mobs: FxHashMap<u32, MobsWithId>,
    /// The first index in `boats`/`carts` of each boat/cart id.
    boat_first: FxHashMap<u32, usize>,
    cart_first: FxHashMap<u32, usize>,
    /// Riders by vehicle: (vehicle order, mob id, object) for each mob not removed
    /// mounted on it, resident then off-level, each vehicle's list by that order.
    riders_by_mount: FxHashMap<u32, Vec<(i64, u32, super::MobObject)>>,
    /// For each live rider in a passenger slot: the vehicles whose slots hold it, in `passenger_slots`' order.
    slot_vehicles: FxHashMap<u32, Vec<u32>>,
    /// The id with each UUID, `None` when several have it.
    by_uuid: FxHashMap<[i32; 4], Option<u32>>,
    /// General entity ids whose save policy is not `GeneralSavePolicy::Save`.
    no_save_general: FxHashSet<u32>,
}

struct MobsWithId {
    /// The first's index in `mobs`.
    first: usize,
    /// Whether one is not removed.
    unremoved: bool,
    /// Whether one is alive and not removed.
    live: bool,
}

fn sized<K, V>(n: usize) -> FxHashMap<K, V> {
    FxHashMap::with_capacity_and_hasher(n, Default::default())
}

impl SaveIndex {
    fn of(game: &Game<'_>) -> Self {
        let mut index = Self {
            lens: lens(game),
            roots: Default::default(),
            mobs: sized(game.mobs.len()),
            boat_first: sized(game.boats.len()),
            cart_first: sized(game.carts.len()),
            riders_by_mount: FxHashMap::default(),
            slot_vehicles: FxHashMap::default(),
            by_uuid: sized(game.persist.uuids.len()),
            no_save_general: FxHashSet::default(),
        };
        for (i, mob) in game.mobs.iter().enumerate() {
            let with_id = index.mobs.entry(mob.id).or_insert(MobsWithId {
                first: i,
                unremoved: false,
                live: false,
            });
            if !mob.removed {
                with_id.unremoved = true;
                with_id.live |= mob.alive();
                if let Some(mount) = mob.extra.mount {
                    index.riders_by_mount.entry(mount).or_default().push((
                        mob.extra.vehicle_order,
                        mob.id,
                        super::MobObject::Resident(i),
                    ));
                }
            }
        }
        for (&object_id, object) in &game.persist.off_level {
            let Some(mob) = object.as_mob() else { continue };
            if !mob.removed
                && let Some(mount) = mob.extra.mount
            {
                index.riders_by_mount.entry(mount).or_default().push((
                    mob.extra.vehicle_order,
                    mob.id,
                    super::MobObject::OffLevel(object_id),
                ));
            }
        }
        for (i, boat) in game.boats.iter().enumerate() {
            index.boat_first.entry(boat.id).or_insert(i);
        }
        for (i, cart) in game.carts.iter().enumerate() {
            index.cart_first.entry(cart.id).or_insert(i);
        }
        for riders in index.riders_by_mount.values_mut() {
            riders.sort_by_key(|&(order, id, _)| (order, id));
        }
        for (&vehicle, slots) in game.persist.passenger_slots.iter() {
            for slot in slots {
                if let PassengerSlot::Live(rider) = slot {
                    let vehicles = index.slot_vehicles.entry(*rider).or_default();
                    // The walk finds a vehicle once, however many of its slots hold the rider.
                    if vehicles.last() != Some(&vehicle) {
                        vehicles.push(vehicle);
                    }
                }
            }
        }
        for (&id, &uuid) in game.persist.uuids.iter() {
            (index.by_uuid.entry(uuid))
                .and_modify(|only| *only = None)
                .or_insert(Some(id));
        }
        let catalog = crate::game::general::general_type_catalog();
        for row in &game.resident_entities.general.rows {
            if catalog.save_policy(row.type_slot) != mod_api::GeneralSavePolicy::Save {
                index.no_save_general.insert(row.id);
            }
        }
        index
    }

    /// The index in `mobs` of the first mob with this id.
    pub(in crate::game) fn mob_first(&self, id: u32) -> Option<usize> {
        self.mobs.get(&id).map(|m| m.first)
    }

    pub(in crate::game) fn has_unremoved_mob(&self, id: u32) -> bool {
        self.mobs.get(&id).is_some_and(|m| m.unremoved)
    }

    pub(in crate::game) fn has_live_mob(&self, id: u32) -> bool {
        self.mobs.get(&id).is_some_and(|m| m.live)
    }

    pub(in crate::game) fn has_boat(&self, id: u32) -> bool {
        self.boat_first.contains_key(&id)
    }

    pub(in crate::game) fn has_cart(&self, id: u32) -> bool {
        self.cart_first.contains_key(&id)
    }

    /// The first index in `boats`/`carts` of the boat/cart with this id.
    pub(in crate::game) fn boat_first(&self, id: u32) -> Option<usize> {
        self.boat_first.get(&id).copied()
    }

    pub(in crate::game) fn cart_first(&self, id: u32) -> Option<usize> {
        self.cart_first.get(&id).copied()
    }

    /// The riders of `id` as (vehicle order, mob id, object), by that order: the
    /// walk in `mob_passenger_objects`, answered from the index. Empty when
    /// no mob not removed rides `id`.
    pub(super) fn riders_of(&self, id: u32) -> &[(i64, u32, super::MobObject)] {
        self.riders_by_mount.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The vehicles whose passenger slots hold `rider`, in the order the slots' walk meets them.
    pub(in crate::game) fn slot_vehicles(&self, rider: u32) -> &[u32] {
        self.slot_vehicles.get(&rider).map_or(&[], Vec::as_slice)
    }

    /// Candidates for a template's separate rider entries. A mounted mob
    /// may also occupy a passenger slot, and only live actors are eligible.
    pub(in crate::game) fn rider_ids(&self) -> impl Iterator<Item = u32> {
        self.riders_by_mount
            .values()
            .flatten()
            .map(|&(_, id, _)| id)
            .chain(self.slot_vehicles.keys().copied())
    }

    /// Whether `id` is a general entity row whose save policy is not `GeneralSavePolicy::Save`.
    pub(in crate::game) fn is_no_save_general(&self, id: u32) -> bool {
        self.no_save_general.contains(&id)
    }

    /// The one id with `uuid` that still has it, or `None` when the index cannot tell (a UUID given out since,
    /// or held by more than one id): the walk decides then.
    pub(in crate::game) fn only_with_uuid(&self, game: &Game<'_>, uuid: [i32; 4]) -> Option<u32> {
        match self.by_uuid.get(&uuid) {
            Some(&Some(id)) if game.persist.uuids.get(&id) == Some(&uuid) => Some(id),
            _ => None,
        }
    }
}

fn lens(game: &Game<'_>) -> [usize; 6] {
    [
        game.mobs.len(),
        game.boats.len(),
        game.carts.len(),
        game.persist.off_level.len(),
        game.persist.passenger_slots.len(),
        game.resident_entities.general.rows.len(),
    ]
}

impl Game<'_> {
    pub(in crate::game) fn with_save_index<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        if self.persist.save_index.is_some() {
            return f(self);
        }
        struct Guard<'a, 'b>(&'a mut Game<'b>);
        impl Drop for Guard<'_, '_> {
            fn drop(&mut self) {
                self.0.persist.save_index = None;
            }
        }
        self.persist.save_index = Some(Box::new(SaveIndex::of(self)));
        f(Guard(self).0)
    }

    pub(in crate::game) fn save_root(&self, id: u32) -> u32 {
        if let Some(index) = self.save_index() {
            return index
                .roots
                .borrow_mut()
                .root(id, |v| self.save_vehicle_of(v));
        }
        super::VehicleRoots::default().root(id, |v| self.save_vehicle_of(v))
    }

    /// The save's index while it describes the level as it is.
    pub(in crate::game) fn save_index(&self) -> Option<&SaveIndex> {
        self.persist
            .save_index
            .as_deref()
            .filter(|index| index.lens == lens(self))
    }
}
