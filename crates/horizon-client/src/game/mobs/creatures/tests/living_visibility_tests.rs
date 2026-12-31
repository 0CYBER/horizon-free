use super::super::native_entity_refs::tests::with_game;
use super::super::native_item_places::tests::{guest, open_to_lan};
use std::sync::{Arc, Mutex};

/// Halves the player's visibility, and logs what it was asked.
struct Halve(Arc<Mutex<Vec<(u32, Option<u32>, f64)>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Halve {
    fn living_visibility(&self, _: &dyn mod_api::Host, event: &mut mod_api::LivingVisibilityEvent) {
        let looking = event.looking.map(|e| e.id());
        self.0
            .lock()
            .unwrap()
            .push((event.entity.entity().id(), looking, event.visibility));
        event.visibility *= 0.5;
    }
}

/// `LivingVisibilityEvent` for a guest a mob targets: the mod gets the
/// guest, the mob and vanilla's percent, and its answer is the percent.
#[test]
#[ignore = "daily"]
fn a_mod_halves_a_guests_visibility() {
    let heard = Arc::default();
    let mods = vec![mod_api::ModEntry::new(
        "halve",
        Box::new(Halve(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            open_to_lan(game);
            let mut seen = guest(5);
            seen.loaded = true;
            game.lan.as_mut().unwrap().hub.guests.push(seen);
            let view = game.lan_guest_views()[0].1.clone();
            let world = game.mob_world_base(&[]);
            assert!(world.mob_hooks.is_some(), "asked only while a mod listens");
            assert_eq!(world.player_visibility(&view, 900, 0.8), 0.4);
            assert_eq!(*heard.lock().unwrap(), [(24, Some(900), 0.8)]);
        });
    });
}

/// Logs `event.entity.player(host)` (as its UUID) under the read-only host.
struct Identify(Arc<Mutex<Vec<Option<u128>>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Identify {
    fn living_visibility(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::LivingVisibilityEvent,
    ) {
        self.0
            .lock()
            .unwrap()
            .push(event.entity.player(host).map(|player| player.uuid()));
    }
}

/// `LivingRef::player(host)` works under a read-only `&dyn Host`: a
/// `living_visibility` listener gets the guest's UUID when a mob looks at
/// them and `None` for a non-player living entity. Direct read-only calls
/// also resolve the host player, an acting guest, and return `None` for a
/// fake player (both parked and acting), a mob, and a stale handle.
#[test]
#[ignore = "daily"]
fn a_mod_names_the_player_whose_visibility_it_is_asked() {
    let heard = Arc::default();
    let mods = vec![mod_api::ModEntry::new(
        "identify",
        Box::new(Identify(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            open_to_lan(game);
            crate::game::native_entity_refs::tests::bind_local_player(game, 1, 11);
            let host_uuid = horizon_client::lan::playerdata::ints_uuid(
                game.level.player_uuid.expect("host player uuid"),
            );
            let host_id = game.player.as_ref().expect("host player").entity_id as u32;
            let mut seen = guest(5);
            seen.loaded = true;
            let guest_id = seen.entity_id as u32;
            let guest_uuid = seen.uuid;
            game.lan.as_mut().unwrap().hub.guests.push(seen);

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                900,
                kind,
                horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
                0.0,
            ));

            let level = game.level("minecraft:overworld").expect("overworld level");
            let fake = game.fake_player(level, 999, "bot").expect("fake player");
            let fake_living = game
                .living(fake.entity())
                .expect("fake player is a living entity");
            let fake_conn = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == 999)
                .expect("fake guest record")
                .conn;

            let view = game.lan_guest_views()[0].1.clone();
            let world = game.mob_world_base(&[]);
            let _ = world.player_visibility(&view, 900, 0.8);
            let _ = world
                .mob_hooks
                .as_ref()
                .unwrap()
                .living_visibility_mob(900, 900, 0.8);
            assert_eq!(*heard.lock().unwrap(), [Some(guest_uuid), None]);

            let host_living = game
                .living(game.entity(host_id).unwrap())
                .expect("host living");
            let guest_living = game
                .living(game.entity(guest_id).unwrap())
                .expect("guest living");
            let mob_living = game.living(game.entity(900).unwrap()).expect("mob living");
            let stale_living = mod_api::LivingRef::new(mod_api::EntityRef::new(
                mod_api::WorldEpoch::new(0),
                host_id,
            ));

            {
                let host: &dyn mod_api::Host = &*game;
                let resolved_host = host_living.player(host).expect("host player");
                assert_eq!(resolved_host.uuid(), host_uuid);
                assert_eq!(resolved_host.entity(), host_living.entity());

                let resolved_guest = guest_living.player(host).expect("guest player");
                assert_eq!(resolved_guest.uuid(), guest_uuid);
                assert_eq!(resolved_guest.entity(), guest_living.entity());

                assert_eq!(fake_living.player(host), None);
                assert_eq!(mob_living.player(host), None);
                assert_eq!(stale_living.player(host), None);
            }

            game.as_guest(5, |game| {
                let host: &dyn mod_api::Host = &*game;
                let acting = guest_living.player(host).expect("acting guest player");
                assert_eq!(acting.uuid(), guest_uuid);
                assert_eq!(acting.entity(), guest_living.entity());
            })
            .unwrap();

            game.as_guest(fake_conn, |game| {
                let host: &dyn mod_api::Host = &*game;
                assert_eq!(fake_living.player(host), None);
            })
            .unwrap();
        });
    });
}
