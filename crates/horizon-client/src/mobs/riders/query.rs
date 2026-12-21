//! Read-only links for resident mobs and the acting player. Callers supply
//! the first link (Game::riding or a known mob's mount), so a player needs
//! no synthetic id and a known rider needs no second lookup.
use super::Mob;

pub trait RidingQuery {
    fn vehicle_of(&self, rider: u32) -> Option<u32>;
    fn riding_root(&self, id: u32, first: Option<u32>) -> u32;
    /// Direct passengers in storage order, before liveness and seat rules.
    fn passenger_slots(&self, vehicle: u32) -> impl Iterator<Item = usize> + '_;
}

impl RidingQuery for [Mob] {
    fn vehicle_of(&self, rider: u32) -> Option<u32> {
        self.iter()
            .find(|m| m.id == rider)
            .and_then(|m| m.extra.mount)
    }

    fn riding_root(&self, id: u32, first: Option<u32>) -> u32 {
        root(id, first, self.len(), |rider| self.vehicle_of(rider))
    }

    fn passenger_slots(&self, vehicle: u32) -> impl Iterator<Item = usize> + '_ {
        self.iter()
            .enumerate()
            .filter_map(move |(slot, m)| (m.extra.mount == Some(vehicle)).then_some(slot))
    }
}

/// A valid chain can visit each potential rider once, plus its first link
/// from outside the view. Keep that bound for malformed cycles.
pub(in crate::mobs) fn root(
    id: u32,
    first: Option<u32>,
    riders: usize,
    vehicle: impl Fn(u32) -> Option<u32>,
) -> u32 {
    std::iter::successors(first, |&id| vehicle(id))
        .take(riders + 1)
        .last()
        .unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    fn rider(id: u32, mount: u32) -> Mob {
        let mut mob = Mob::new(id, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        mob.extra.mount = Some(mount);
        mob
    }

    #[test]
    fn player_and_mob_links_end_at_their_vehicle_or_dismount() {
        let (boat, cart) = (70, 80);
        let mut mobs = [rider(4, boat), rider(2, 4), rider(3, cart)];
        let riding = Some(2);
        assert_eq!(mobs.riding_root(1, riding), boat);
        assert_eq!(mobs.riding_root(3, mobs.vehicle_of(3)), cart);
        mobs[0].extra.mount = None;
        assert_eq!(mobs.riding_root(1, riding), 4);
        assert_eq!(mobs.riding_root(1, None), 1);
    }

    #[test]
    fn direct_passengers_keep_slot_order_and_skip_indirect_riders() {
        let mobs = [rider(9, 70), rider(6, 9), rider(2, 70)];
        let ids: Vec<_> = mobs.passenger_slots(70).map(|i| mobs[i].id).collect();
        assert_eq!(ids, [9, 2]);
    }

    #[test]
    fn cyclic_mounts_stop_at_the_callers_link_limit() {
        let mobs = [rider(1, 2), rider(2, 1)];
        assert_eq!(mobs.riding_root(2, Some(1)), 1);
    }
}
