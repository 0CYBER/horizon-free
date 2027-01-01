use super::super::native_entity_refs::tests::with_game;
use super::super::native_item_places::tests::{guest, open_to_lan};
use horizon_client::entities::ExperienceOrb;
use horizon_core::{geometry::Vec3, random::RandomSource};

#[test]
#[ignore = "daily"]
fn a_guest_picks_an_orb_with_their_own_random() {
    with_game(|game| {
        open_to_lan(game);
        let mut g = guest(1);
        g.loaded = true;
        g.position = [16.0, 70.0, 0.5];
        game.lan.as_mut().unwrap().hub.guests.push(g);
        game.as_guest(1, |game| game.player.as_mut().unwrap().random.set_seed(0))
            .unwrap();

        // Section 0 comes before section 1 even though its orb joined second.
        let right = Vec3::new(16.5, 70.0, 0.5);
        let left = Vec3::new(15.5, 70.0, 0.5);
        game.orbs.push(ExperienceOrb::new(41, right, Vec3::ZERO, 7));
        game.orbs.push(ExperienceOrb::new(40, left, Vec3::ZERO, 1));
        game.guest_orbs(0);
        game.guest_orbs(0);

        let guest = &game.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.xp_total, 7);
        assert_eq!(game.orbs.len(), 1);
        assert_eq!(game.orbs[0].id, 40);
        // Seed 0 after nextInt(2) and the cooldown tick's nextInt(1).
        assert_eq!(
            guest.motion.as_ref().unwrap().random.clone().next_int(),
            1_033_096_058
        );
    });
}

/// Listens to `pickup_xp`, canceling it when told to.
struct Listen(bool);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Listen {
    fn pickup_xp(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PickupXpEvent<'_>,
    ) -> mod_api::Flow {
        if self.0 {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// A guest takes the orb it stands in: the orb's id left in the level and the
/// guest's total experience after.
fn take_orb() -> (bool, i32) {
    let mut out = (false, 0);
    with_game(|game| {
        open_to_lan(game);
        let mut g = guest(1);
        g.loaded = true;
        g.position = [0.5, 70.0, 0.5];
        game.lan.as_mut().unwrap().hub.guests.push(g);
        let p = Vec3::new(0.5, 70.0, 0.5);
        game.orbs.push(ExperienceOrb {
            stuck: horizon_core::geometry::Vec3::ZERO,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            id: 40,
            position: p,
            previous: p,
            velocity: Vec3::ZERO,
            value: 7,
            age: 0,
            on_ground: true,
            support: Default::default(),
            count: 1,
            fire_ticks: 0,
            ticks: 0,
            air: 300,
            health: 5,
            no_gravity: true,
            following: None,
            first_tick: false,
            fall_distance: 0.0,
            size_answer: None,
        });
        game.guest_orbs(0);
        let left = game.orbs.iter().any(|o| o.id == 40);
        out = (left, game.lan.as_ref().unwrap().hub.guests[0].xp_total);
    });
    out
}

/// `PlayerXpEvent.PickupXp` through the shared `listened` probe: a pickup goes the
/// same with no listener and with one that changes nothing, and a cancel keeps the orb.
#[test]
#[ignore = "daily"]
fn pickup_xp_is_the_same_with_and_without_a_listener() {
    let none = take_orb();
    assert_eq!(none, (false, 7));
    let mods = vec![mod_api::ModEntry::new("listen", Box::new(Listen(false)))].into();
    mod_platform::testing::with_mods(mods, || assert_eq!(take_orb(), none));
    let mods = vec![mod_api::ModEntry::new("cancel", Box::new(Listen(true)))].into();
    mod_platform::testing::with_mods(mods, || assert_eq!(take_orb(), (true, 0)));
}
