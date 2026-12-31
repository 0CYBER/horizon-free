use super::{EntityHandle, EntityLists, JoinOrderError};
use crate::game::{boats::Boat, fireworks::Rocket, trident::ThrownTrident};
use horizon_client::entities::ArmorStand;
use horizon_client::join_seq::JoinList;
use horizon_core::geometry::Vec3;

fn at() -> Vec3 {
    Vec3::new(0.5, 100.0, 0.5)
}

#[derive(Default)]
struct Lists {
    stands: JoinList<ArmorStand>,
    tridents: JoinList<ThrownTrident>,
    rockets: JoinList<Rocket>,
    boats: JoinList<Boat, false>,
}

impl Lists {
    fn view(&self) -> EntityLists<'_> {
        EntityLists {
            mobs: &[],
            dropped: &[],
            boats: &self.boats,
            carts: &[],
            armor_stands: &self.stands,
            tnts: &[],
            falling: &[],
            orbs: &[],
            projectiles: &[],
            rockets: &self.rockets,
            tridents: &self.tridents,
            general: &[],
        }
    }
    fn walk(&self) -> Result<Vec<EntityHandle>, JoinOrderError> {
        let mut seen = Vec::new();
        self.view().walk_in_join_order(|h, _| seen.push(h))?;
        Ok(seen)
    }
}

/// Joins five kinds' entities interleaved, the way a level gets them.
fn mixed() -> (Lists, Vec<EntityHandle>) {
    let mut l = Lists::default();
    l.trident(1);
    l.rocket(2);
    l.stand(3);
    l.boat(4);
    l.trident(5);
    l.stand(6);
    l.rocket(7);
    let joined = vec![
        EntityHandle::Trident(0),
        EntityHandle::Rocket(0),
        EntityHandle::ArmorStand(0),
        EntityHandle::Boat(0),
        EntityHandle::Trident(1),
        EntityHandle::ArmorStand(1),
        EntityHandle::Rocket(1),
    ];
    (l, joined)
}

impl Lists {
    fn stand(&mut self, id: u32) {
        self.stands.push(ArmorStand::new(id, at(), 0.0));
    }
    fn trident(&mut self, id: u32) {
        self.tridents
            .push(ThrownTrident::remote(id, at(), 0.0, 0.0));
    }
    fn rocket(&mut self, id: u32) {
        self.rockets.push(Rocket::remote(id, at(), Vec3::ZERO));
    }
    fn boat(&mut self, id: u32) {
        self.boats.push(Boat::new(id, "oak".into(), at(), 0.0));
    }
}

#[test]
fn walk_handle_tracks_removal_and_transfer_between_level_lists() {
    let find = |level: &Lists, id| {
        crate::game::resident_state::ResidentEntities::walk_handle(level.view(), id)
    };
    let mut source = Lists::default();
    let mut destination = Lists::default();
    source.boat(10);
    source.boat(11);
    source.rocket(12);
    assert_eq!(find(&source, 11), Some(EntityHandle::Boat(1)));
    assert_eq!(find(&source, 12), Some(EntityHandle::Rocket(0)));

    source.boats.remove(0);
    assert_eq!(find(&source, 10), None);
    assert_eq!(find(&source, 11), Some(EntityHandle::Boat(0)));

    destination.boat(13);
    destination.boats.push(source.boats.remove(0));
    assert_eq!(find(&source, 11), None);
    assert_eq!(find(&destination, 11), Some(EntityHandle::Boat(1)));
    assert_eq!(find(&destination, 12), None);
}

/// The walk visits entities in the order they joined, not list by list.
#[test]
fn mixed_kinds_are_visited_in_join_order() {
    let (lists, joined) = mixed();
    assert_eq!(lists.walk().unwrap(), joined);
    // Walked list by list they would come in another order.
    assert_ne!(joined[0], EntityHandle::ArmorStand(0));
}

/// An entity taken out and put back (a tick takes its list) keeps its place.
#[test]
fn an_entity_put_back_keeps_its_join_number() {
    let (mut lists, joined) = mixed();
    let taken = lists.tridents.lift();
    let before: Vec<_> = taken
        .iter()
        .map(horizon_client::join_seq::Joined::join_seq)
        .collect();
    let mut back = JoinList::default();
    for t in taken {
        back.push(t);
    }
    lists.tridents = back;
    let after: Vec<_> = lists
        .tridents
        .iter()
        .map(horizon_client::join_seq::Joined::join_seq)
        .collect();
    assert_eq!(before, after);
    assert_eq!(lists.walk().unwrap(), joined);
}

/// The walk is checked: a list out of join order, or an entity that never
/// went through the list's `push`, is reported and not walked past.
#[test]
fn the_walk_reports_a_list_out_of_order_and_an_entity_that_never_joined() {
    let (mut lists, _) = mixed();
    lists.tridents.swap(0, 1);
    assert!(matches!(lists.walk(), Err(JoinOrderError::OutOfOrder(_))));
    let (mut lists, _) = mixed();
    lists.stands.push(ArmorStand::new(9, at(), 0.0));
    lists.stands[2].join = horizon_client::join_seq::JoinSeq::UNJOINED;
    assert_eq!(
        lists.walk(),
        Err(JoinOrderError::Unjoined(EntityHandle::ArmorStand(2)))
    );
}
