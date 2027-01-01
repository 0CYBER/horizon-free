use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::entities::ExperienceOrb;
use horizon_core::geometry::Vec3;

/// How a `pickup_xp` listener removes the touched orb during the hook.
#[derive(Clone, Copy)]
enum KillMode {
    /// Deferred removal (`EntityRef::remove(..., RemovalReason::Killed)`): the orb stays in
    /// `self.orbs` until `native_removals_flush`, marked in `persist.removals`.
    RemoveKilled,
    /// Immediate physical removal via `/kill`: shifts later orbs down into the stale index.
    KillCommand,
}

struct KillTouchedOrb(KillMode);
#[mod_api::__subscriptions]
impl mod_api::Hooks for KillTouchedOrb {
    fn pickup_xp(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PickupXpEvent<'_>,
    ) -> mod_api::Flow {
        event.value = 99;
        event.count = 5;
        match self.0 {
            KillMode::RemoveKilled => {
                let orb = host.entity(event.orb).expect("touched orb handle");
                assert!(orb.remove(host, mod_api::RemovalReason::Killed));
            }
            KillMode::KillCommand => {
                assert!(host.commands().run_command(
                    "kill @e[type=minecraft:experience_orb,x=0.5,y=70.0,z=0.5,distance=..2]"
                ));
            }
        }
        mod_api::Flow::Continue
    }
}

fn test_orb(id: u32, x: f64, value: i32, count: u32) -> ExperienceOrb {
    let p = Vec3::new(x, 70.0, 0.5);
    ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        id,
        position: p,
        previous: p,
        velocity: Vec3::ZERO,
        value,
        age: 0,
        on_ground: true,
        support: Default::default(),
        count,
        fire_ticks: 0,
        ticks: 0,
        air: 300,
        health: 5,
        no_gravity: true,
        following: None,
        first_tick: false,
        fall_distance: 0.0,
        size_answer: None,
    }
}

#[test]
#[ignore = "daily"]
fn staff_vanish_blocks_guest_orb_pickup_until_shown() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            open_to_lan(game);
            let mut g = guest(1);
            g.loaded = true;
            g.position = [0.5, 70.0, 0.5];
            game.lan.as_mut().unwrap().hub.guests.push(g);
            game.orbs.push(test_orb(40, 0.5, 7, 1));
            let staff = game.player(123).unwrap();
            let node = mod_api::PermissionNode::new(
                "staff-tools.vanish.see",
                mod_api::PermissionValueType::Boolean,
            );
            assert!(game.player_hide_node(staff, Some(&node)));
            game.guest_orbs(0);
            assert!(!game.guest_take_orb(1, 40));
            assert_eq!(game.orbs.len(), 1);
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].xp_total, 0);
            assert!(game.player_hide_node(staff, None));
            game.guest_orbs(0);
            assert!(game.orbs.is_empty());
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].xp_total, 7);
        });
    });
}

#[test]
#[ignore = "daily"]
fn staff_vanish_blocks_local_orb_pickup_until_shown() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            open_to_lan(game);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 70.0, 0.5))
                    .unwrap(),
            );
            game.experience = Default::default();
            let uuid = game.native_acting_id();
            let node = mod_api::PermissionNode::new(
                "staff-tools.vanish.see",
                mod_api::PermissionValueType::Boolean,
            );
            game.orbs.push(test_orb(40, 0.5, 7, 1));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_node_hidden(uuid, Some(node));
            game.tick_experience();
            assert_eq!(game.experience.total, 0);
            assert_eq!(game.orbs.len(), 1);
            game.lan.as_mut().unwrap().hub.set_node_hidden(uuid, None);
            game.tick_experience();
            assert_eq!(game.experience.total, 7);
            assert!(game.orbs.is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn guest_pickup_xp_killing_orb_grants_no_xp_and_leaves_other_orb_untouched() {
    for mode in [KillMode::RemoveKilled, KillMode::KillCommand] {
        let mods = vec![mod_api::ModEntry::new(
            "kill",
            Box::new(KillTouchedOrb(mode)),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                open_to_lan(game);
                let mut g = guest(1);
                g.loaded = true;
                g.position = [0.5, 70.0, 0.5];
                game.lan.as_mut().unwrap().hub.guests.push(g);
                game.orbs.push(test_orb(40, 0.5, 7, 1));
                game.orbs.push(test_orb(41, 50.5, 13, 2));

                game.guest_orbs(0);

                let host = game.lan.as_ref().unwrap();
                assert_eq!(host.hub.guests[0].xp_total, 0);
                assert_eq!(host.play.get(&1).map_or(0, |p| p.xp_delay), 0);
                let other = game
                    .orbs
                    .iter()
                    .find(|o| o.id == 41)
                    .expect("other orb must remain");
                assert_eq!((other.value, other.count), (13, 2));
                game.native_removals_flush();
                assert!(!game.orbs.iter().any(|o| o.id == 40));
                assert_eq!(game.orbs.len(), 1);
                assert_eq!(
                    (game.orbs[0].id, game.orbs[0].value, game.orbs[0].count),
                    (41, 13, 2)
                );
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn local_pickup_xp_killing_orb_grants_no_xp_and_leaves_other_orb_untouched() {
    for mode in [KillMode::RemoveKilled, KillMode::KillCommand] {
        let mods = vec![mod_api::ModEntry::new(
            "kill",
            Box::new(KillTouchedOrb(mode)),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                open_to_lan(game);
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(0.5, 70.0, 0.5),
                    )
                    .unwrap(),
                );
                game.experience = Default::default();
                game.xp_delay = 0;
                game.orbs.push(test_orb(40, 0.5, 7, 1));
                game.orbs.push(test_orb(41, 50.5, 13, 2));

                game.tick_experience();

                assert_eq!(game.experience.total, 0);
                assert_eq!(game.xp_delay, 0);
                let other = game
                    .orbs
                    .iter()
                    .find(|o| o.id == 41)
                    .expect("other orb must remain");
                assert_eq!((other.value, other.count), (13, 2));
                game.native_removals_flush();
                assert!(!game.orbs.iter().any(|o| o.id == 40));
                assert_eq!(game.orbs.len(), 1);
                assert_eq!(
                    (game.orbs[0].id, game.orbs[0].value, game.orbs[0].count),
                    (41, 13, 2)
                );
            });
        });
    }
}
