//! A player's `Entity.boardingCooldown` is always 0: `Player.removeVehicle`
//! zeroes the 60 ticks `Entity.removePassenger` just set (#11158), so
//! `Entity.canRide` only asks that the player is not sneaking, which each
//! vehicle's interaction checks. Mobs keep theirs in `extra.boarding_cooldown`
//! (`boat_passengers::BOARDING_COOLDOWN`).
use super::Game;

/// `Entity.getIndirectPassengersStream` for `vehicle`: the vehicle and every
/// vehicle riding it, directly or through another rider. `mounts` holds
/// `(vehicle, its vehicle)` for every mob.
pub(super) fn passenger_vehicles(vehicle: u32, mounts: &[(u32, Option<u32>)]) -> Vec<u32> {
    let mut ids = vec![vehicle];
    let mut i = 0;
    while i < ids.len() {
        let v = ids[i];
        i += 1;
        for &(id, mount) in mounts {
            if mount == Some(v) && !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

impl Game<'_> {
    /// `Entity.startRiding` for the acting player: the rider link, then
    /// `CriteriaTriggers.START_RIDING_TRIGGER` for every server player the
    /// vehicle carries.
    pub(super) fn start_riding(&mut self, vehicle: u32) {
        self.riding = Some(vehicle);
        self.seat_acting_player(vehicle);
        self.note_started_riding(vehicle);
    }

    /// `Entity.passengers` of `vehicle`, first passenger first: each one's place, id and whether
    /// it is a player. Places tie only for those that never boarded through `addPassenger` (a
    /// load keeps its list order), players ahead.
    pub(in crate::game) fn seated_passengers(&self, vehicle: u32) -> Vec<(i64, u32, bool)> {
        let mut seats = Vec::new();
        self.visit_seats(vehicle, |seat| seats.push(seat));
        seats.sort_by_key(|&(place, ..)| place);
        seats
    }

    /// Whether [`Self::seated_passengers`] and [`Self::ordered_live_passengers`] of `vehicle`
    /// are both empty, without the latter's walks over every mob: with no one seated, no mob
    /// or general entity names `vehicle`, so only its saved passenger slots can hold a rider.
    pub(in crate::game) fn nobody_aboard(&self, vehicle: u32) -> bool {
        self.seat_counts(vehicle).0 == 0 && self.slot_live_passengers(vehicle).is_empty()
    }

    /// `Entity.getPassengers`: capacity and ordering use the same live links.
    /// Counting must not build or sort a passenger list.
    fn visit_seats(&self, vehicle: u32, mut visit: impl FnMut((i64, u32, bool))) {
        let acting = self.lan_acting.filter(|_| self.player.is_some());
        let mut acting_listed = false;
        if let Some(host) = &self.lan {
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| g.placed && g.dimension == self.dim.id())
            {
                let rides = if acting == Some(g.conn) {
                    acting_listed = true;
                    self.riding
                } else {
                    g.vehicle
                };
                if rides == Some(vehicle) {
                    visit((g.vehicle_order, g.entity_id as u32, true));
                }
            }
        }
        // A player acting outside the placed list sits at the front.
        if !acting_listed && self.riding == Some(vehicle) {
            visit((i64::MIN, self.lan_acting_entity.unwrap_or(0), true));
        }
        self.visit_vehicle_mobs(vehicle, |m| {
            if !m.removed {
                visit((m.extra.vehicle_order, m.id, false));
            }
        });
        if !self.resident_entities.general.rows.is_empty() {
            for row in self.general_riders(vehicle) {
                visit((row.vehicle_order, row.id, false));
            }
        }
    }

    /// Only the first seat can give its player control. Use the same order
    /// as `seated_passengers` without building a list for each movement.
    pub(super) fn first_player_on(&self, vehicle: u32, player: u32) -> bool {
        let mut first: Option<(i64, u32, bool)> = None;
        self.visit_seats(vehicle, |seat| {
            if first.is_none_or(|f| seat.0 < f.0) {
                first = Some(seat);
            }
        });
        first.is_some_and(|(_, id, is_player)| is_player && id == player)
    }

    /// (Total occupants, players), including retained riders.
    pub(in crate::game) fn seat_counts(&self, vehicle: u32) -> (usize, usize) {
        let mut count = (0, 0);
        self.visit_seats(vehicle, |(_, _, player)| {
            count.0 += 1;
            count.1 += usize::from(player);
        });
        count
    }
    /// A general passenger follows all players (in a tie) and mobs in the
    /// seat walk. Its boarding order is unique among general passengers.
    pub(in crate::game) fn general_seat(&self, vehicle: u32, order: i64) -> (usize, usize) {
        let mut seat = 0;
        let mut total = 0;
        self.visit_seats(vehicle, |(place, ..)| {
            total += 1;
            seat += usize::from(place < order);
        });
        (seat, total)
    }
    /// `Entity.addPassenger`: the place of `rider` getting on `vehicle`. On a server a player
    /// goes ahead of a first passenger that is no player; everything else goes last.
    pub(in crate::game) fn boarding_order(&self, vehicle: u32, rider: u32, player: bool) -> i64 {
        let mut aboard = self.seated_passengers(vehicle);
        aboard.retain(|&(_, id, _)| id != rider);
        match (aboard.first(), aboard.last()) {
            (Some(&(first, _, false)), _) if player => first - 1,
            (_, Some(&(last, ..))) => last + 1,
            _ => 0,
        }
    }
    /// Only the first passenger can be the mob controller. Players sit
    /// ahead of mobs, and an earlier general rider does not yield its seat.
    pub(in crate::game) fn mob_can_lead_seats(&self, vehicle: u32, order: i64) -> bool {
        self.riding != Some(vehicle)
            && !self.ridden_by_guest(vehicle)
            && (self.resident_entities.general.rows.is_empty()
                || self
                    .general_riders(vehicle)
                    .next()
                    .is_none_or(|row| row.vehicle_order >= order))
    }
    /// `addPassenger` for the mob `id`, linked to its vehicle just now.
    pub(in crate::game) fn seat_mob(&mut self, id: u32) {
        let mount = self.mob_object(id);
        let Some(vehicle) = mount.and_then(|m| m.extra.mount) else {
            return;
        };
        let order = self.boarding_order(vehicle, id, false);
        if let Some(m) = self.mob_object_mut(id) {
            m.extra.vehicle_order = order;
        }
        if !self.mob_can_lead_seats(vehicle, order)
            && let Some(m) = self.mob_object_mut(vehicle)
            && m.extra.rider == Some(id)
        {
            m.extra.rider = None;
        }
    }
    /// `addPassenger` for the acting guest, now in `vehicle`.
    pub(in crate::game) fn seat_acting_player(&mut self, vehicle: u32) {
        let (Some(conn), Some(me)) = (self.lan_acting, self.lan_acting_entity) else {
            return;
        };
        let order = self.boarding_order(vehicle, me, true);
        if let Some(host) = self.lan.as_mut() {
            host.hub.update_guest(conn, |g| g.vehicle_order = order);
        }
    }

    /// A rider link changed on `vehicle` (`sendEventAndTriggers`). Every
    /// player aboard hears the trigger; a host's turn can fire it now, while
    /// a guest's turn (the hub held by its action) leaves it for
    /// [`Self::flush_started_riding`] once every player is back in place.
    pub(super) fn note_started_riding(&mut self, vehicle: u32) {
        self.started_riding.push(vehicle);
        if self.lan.is_some() && self.lan_acting.is_none() {
            self.flush_started_riding();
        }
    }

    /// Fires the queued `started_riding` triggers with every player in place.
    pub(super) fn flush_started_riding(&mut self) {
        for vehicle in std::mem::take(&mut self.started_riding) {
            self.trigger_started_riding(vehicle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn retained_passengers_occupy_seats_in_boarding_order() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            use horizon_client::mobs::Mob;
            use horizon_core::geometry::Vec3;
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            for (id, order) in [(74, 2), (72, 0)] {
                let mut m = Mob::new(id, pig.clone(), Vec3::ZERO, 0.0);
                m.extra.mount = Some(71);
                m.extra.vehicle_order = order;
                game.persist
                    .off_level
                    .insert(id, crate::game::persist::OffLevel::Mob(m));
            }
            let mut resident = Mob::new(73, pig, Vec3::ZERO, 0.0);
            resident.extra.mount = Some(71);
            resident.extra.vehicle_order = 1;
            game.mobs.push(resident);
            assert_eq!(
                game.seated_passengers(71),
                vec![(0, 72, false), (1, 73, false), (2, 74, false)]
            );
            assert_eq!(game.boarding_order(71, 75, false), 3);
            assert_eq!(game.boarding_order(71, 75, true), -1);
            game.seat_mob(72);
            assert_eq!(game.mob_object(72).unwrap().extra.vehicle_order, 3);
        });
    }

    /// Each kind of rider takes a vehicle's seat, so a cart with one does not wait for the
    /// entities before it; a discarded mob does not.
    #[test]
    #[ignore = "daily"]
    fn every_kind_of_rider_counts_as_aboard() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            use crate::game::minecarts::{CartKind, Minecart};
            use crate::game::persist::{OffLevel, PassengerSlot};
            use horizon_client::mobs::Mob;
            use horizon_core::geometry::Vec3;
            game.build_registries();
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.next_entity += 4;
            let [vehicle, slotted, resident, retained] =
                [3, 2, 1, 0].map(|back| game.next_entity - back);
            game.carts
                .push(Minecart::new(vehicle, CartKind::Rideable, Vec3::ZERO));
            game.vehicles_ticking(true);
            assert!(game.nobody_aboard(vehicle));

            // A cart rides through the vehicle's saved slot alone.
            game.carts
                .push(Minecart::new(slotted, CartKind::Rideable, Vec3::ZERO));
            game.persist
                .passenger_slots
                .insert(vehicle, vec![PassengerSlot::Live(slotted)]);
            assert!(!game.nobody_aboard(vehicle), "slot rider");
            game.persist.passenger_slots.remove(&vehicle);

            let mut rider = Mob::new(resident, pig.clone(), Vec3::ZERO, 0.0);
            rider.extra.mount = Some(vehicle);
            game.mobs.push(rider);
            assert!(!game.nobody_aboard(vehicle), "mob");
            game.mobs[0].health = 0.0;
            assert!(!game.nobody_aboard(vehicle), "dying mob");
            game.mobs[0].removed = true;
            assert!(game.nobody_aboard(vehicle), "discarded mob");

            let mut rider = Mob::new(retained, pig, Vec3::ZERO, 0.0);
            rider.extra.mount = Some(vehicle);
            game.persist
                .off_level
                .insert(retained, OffLevel::Mob(rider));
            assert!(!game.nobody_aboard(vehicle), "mob off the level");
            game.persist.off_level.remove(&retained);

            game.riding = Some(vehicle);
            assert!(!game.nobody_aboard(vehicle), "player");
            game.vehicles_ticking(false);
        });
    }

    #[test]
    fn started_riding_reaches_every_rider_of_the_vehicle() {
        // Entity.startRiding: START_RIDING_TRIGGER for every ServerPlayer in
        // entityToRide.getIndirectPassengersStream(). A mob between two
        // riders is still part of that stream, and another vehicle is not.
        let mounts = [(7, Some(5)), (8, Some(7)), (9, Some(4))];
        let aboard = passenger_vehicles(5, &mounts);
        assert!(aboard.contains(&5), "the rider on the vehicle itself");
        assert!(aboard.contains(&7), "the mob in the vehicle's seat");
        assert!(aboard.contains(&8), "the rider of that mob");
        assert!(!aboard.contains(&9), "a mob riding another vehicle");
        assert!(!aboard.contains(&6), "a mob riding nothing");
    }
}
