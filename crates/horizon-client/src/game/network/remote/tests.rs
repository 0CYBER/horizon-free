use super::super::api_values::TryIntoApi;
use super::super::{
    Screen,
    execution_role::ExecutionRole,
    native_entity_refs::tests::{with_client_game, with_game},
};
use horizon_client::{chunk::Chunk, level_loading::Reason, mobs::Mob, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    connection::Pipe,
    entity_data::{Value, serializer},
    packets::play::{self, Clientbound as C, SpawnInfo},
};
use std::sync::Arc;

#[path = "sync_parity_tests.rs"]
mod sync_parity_tests;

mod predicted_block_notice_tests {
    include!("predicted_block_notice_tests.rs");
}

mod client_living_hurt_tests {
    include!("client_living_hurt_tests.rs");
}

#[test]
#[ignore = "daily"]
fn content_do_push_also_controls_a_guests_local_push() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "Push").unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        let mut kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        Arc::make_mut(&mut kind).flags.is_pushable = Some(false);
        game.mobs
            .push(Mob::new(9, kind, Vec3::new(0.75, 64.0, 0.5), 0.0));
        assert!(game.remote_pushes(false).x < 0.0);
        Arc::make_mut(&mut game.mobs[0].kind).flags.skip_do_push = true;
        assert_eq!(game.remote_pushes(false), Vec3::ZERO);
    });
}

#[test]
#[ignore = "daily"]
fn vehicle_tick_groups_boat_pushes_and_preserves_the_drivers_codec() {
    use super::*;
    use crate::game::{boats::Boat, native_entity_refs::tests::with_client_game};

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "VehicleTick").unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.spawn_entity(9, 9, "minecraft:oak_boat", [1.5, 64.0, 0.5], [0.0; 3]);
        game.boats
            .push(Boat::new(9, "oak".into(), Vec3::new(1.5, 64.0, 0.5), 0.0));
        let one_push = Vec3::new(-f64::from(0.05_f32), 0.0, 0.0);
        assert_eq!(game.remote_pushes(true), Vec3::ZERO);
        assert_eq!(game.remote_pushes(false), one_push);
        let remote = game.remote.as_mut().unwrap();
        remote.ticked_before_player.insert(9);
        remote.first_passenger = true;
        assert_eq!(game.remote_pushes(true), one_push);
        assert_eq!(game.remote_pushes(false), Vec3::ZERO);
        game.riding = Some(9);
        assert_eq!(game.remote_pushes(true), Vec3::ZERO);
        let step = || {
            C::MoveEntityPos(play::MoveEntityPos(play::MoveEntity {
                id: 9,
                delta: Some(play::VecDelta::Linear([4096, 0, 0])),
                rotation: None,
                on_ground: true,
            }))
        };
        game.handle_packet(step()).unwrap();
        game.remote.as_mut().unwrap().first_passenger = false;
        game.tick_remote_entities(true);
        assert_eq!(
            game.boats[0].position.x, 1.5,
            "a driver update never replays"
        );
        game.handle_packet(step()).unwrap();
        for _ in 0..3 {
            game.tick_remote_entities(true);
        }
        assert_eq!(
            game.boats[0].position.x, 3.5,
            "both deltas advanced the codec"
        );
        assert!(game.remote_vehicle_packets().is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn vehicle_tick_missing_seat_still_collides_with_a_boat() {
    use super::*;
    use crate::game::{boats::Boat, native_entity_refs::tests::with_client_game};

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "MissingSeat").unwrap();
        game.remote.as_mut().unwrap().level_load.finish();
        game.screen = Screen::Playing;
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.boats
            .push(Boat::new(9, "oak".into(), Vec3::new(0.5, 64.0, 1.625), 0.0));
        // The vehicle the player sits in is gone: the tick detaches the rider and walks it.
        game.riding = Some(42);
        game.tick_local_player(Vec::new(), Vec3::new(0.0, 0.0, 0.6), 7, None)
            .unwrap();
        let player = game.player.as_ref().unwrap();
        assert_eq!(game.riding, None);
        assert!(player.collision.horizontal);
        assert!((player.position.z - 0.6375).abs() < 1.0e-6);
    });
}

#[test]
#[ignore = "daily"]
fn vehicle_tick_travels_before_seating_and_crouches_after_dismount() {
    use super::*;
    use crate::game::{boats::Boat, native_entity_refs::tests::with_client_game};

    with_client_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        game.remote.as_mut().unwrap().level_load.finish();
        game.screen = Screen::Playing;
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        let start = Vec3::new(1.5, 64.0, 1.5);
        game.player = Some(PlayerMotion::new(game.motion, start).unwrap());
        game.player.as_mut().unwrap().ground.on_ground = true;
        game.boats.push(Boat::new(9, "oak".into(), start, 0.0));
        game.riding = Some(9);
        game.keys.insert(KeyCode::ShiftLeft);
        game.keys.insert(KeyCode::KeyW);
        game.tick_local_player(Vec::new(), Vec3::ZERO, 7, None)
            .unwrap();
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.position, game.player_boat_seat(0));
        assert!(!player.ground.on_ground);
        assert!(
            player.velocity.z > 0.0 && player.velocity.y < 0.0,
            "{:?}",
            player.velocity
        );
        let seat = player.position;
        // The look packet sent while seated must already say airborne.
        let mut next_move = || loop {
            let (id, body) = reader.recv().unwrap();
            let packet = S::decode(id, &body).unwrap();
            if matches!(
                packet,
                S::MovePlayerRot(_)
                    | S::MovePlayerPos(_)
                    | S::MovePlayerPosRot(_)
                    | S::MovePlayerStatus(_)
            ) {
                break packet;
            }
        };
        let S::MovePlayerRot(look) = next_move() else {
            panic!("expected rider look");
        };
        assert_eq!(look.flags & 1, 0);
        game.remote_set_passengers(9, &[]);
        game.boats.clear();
        game.keys.remove(&KeyCode::KeyW);
        game.tick_local_player(Vec::new(), Vec3::ZERO, 7, None)
            .unwrap();
        let player = game.player.as_ref().unwrap();
        assert!(player.local_crouching);
        assert!(
            player.position.z > seat.z,
            "the passenger's motion survives dismount"
        );
        let (y, z, flags) = match next_move() {
            S::MovePlayerPos(p) => (p.y, p.z, p.flags),
            S::MovePlayerPosRot(p) => (p.y, p.z, p.flags),
            _ => panic!("expected the dismount move, not a status or rotation packet"),
        };
        assert!(y < seat.y && z > seat.z);
        assert_eq!(flags & 1, 0);
    });
}

#[test]
#[ignore = "daily"]
fn menu_title_snapshot_tracks_open_replacement_and_close() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "menu-title-test").unwrap();
        let remote = game.remote.as_mut().unwrap();
        for value in [Some("first"), Some("replacement"), None] {
            remote.set_menu_title(value.map(horizon_client::text::Text::literal));
            assert_eq!(
                remote.menu_title_snapshot(),
                remote.menu_title.try_into_api().unwrap().as_ref()
            );
        }
    });
}
/// `ClientPacketListener.handleOpenScreen` sets the menu's screen, which replaces an open
/// `DialogScreen`: the dialog is gone and the chest shows, not a chest under the dialog.
#[test]
#[ignore = "daily"]
fn a_menu_the_server_opens_closes_an_open_dialog() {
    use horizon_protocol::packets::play::DialogHolder;

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "dialog-then-menu").unwrap();
        let notice = Tag::compound([
            ("type", Tag::String("minecraft:notice".into())),
            ("title", Tag::String("Welcome".into())),
        ]);
        game.handle_packet(C::ShowDialog(play::ShowDialog {
            dialog: DialogHolder::Direct(notice),
        }))
        .unwrap();
        assert!(game.dialog_open());
        // `MenuScreens.create` sets no screen for a menu type it has no screen for, and
        // `handleMountScreenOpen` none for an entity that is no mount: the dialog stays.
        game.handle_packet(C::MountScreenOpen(play::MountScreenOpen {
            container: 6,
            columns: 3,
            entity: 4242,
        }))
        .unwrap();
        assert!(game.dialog_open());
        let chest = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:generic_9x3")
            .unwrap();
        game.handle_packet(C::OpenScreen(play::OpenScreen {
            container: 7,
            menu: chest,
            title: Tag::String("Chest".into()),
        }))
        .unwrap();
        assert!(!game.dialog_open());
        assert!(game.screen == super::super::Screen::Inventory);
        assert_eq!(game.remote_menu_type(), Some("minecraft:generic_9x3"));
    });
}
#[test]
#[ignore = "daily"]
fn menu_title_snapshot_follows_packet_and_close_paths() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "menu-title-paths").unwrap();
        let menu_id = |game: &Game<'_>, name: &str| {
            game.remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id(name)
                .unwrap()
        };
        let chest = menu_id(game, "minecraft:generic_9x3");
        let lectern = menu_id(game, "minecraft:lectern");
        let open = |game: &mut Game<'_>, menu, title: &str| {
            game.handle_packet(C::OpenScreen(play::OpenScreen {
                container: 7,
                menu,
                title: Tag::String(title.into()),
            }))
            .unwrap();
        };
        let snapshot = |game: &Game<'_>| {
            let shared = game
                .remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .unwrap();
            let observed = game.test_observed_title().unwrap();
            assert!(Arc::ptr_eq(&observed, &shared));
            shared
        };
        open(game, chest, "first");
        let first = snapshot(game);
        open(game, chest, "replacement");
        let replacement = snapshot(game);
        assert!(!Arc::ptr_eq(&first, &replacement));
        assert_ne!(first, replacement);
        game.handle_packet(C::ContainerClose(play::ContainerClose { container: 7 }))
            .unwrap();
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        assert!(game.test_observed_title().is_none());
        open(game, chest, "again");
        snapshot(game);
        game.remote_close_container();
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        open(game, chest, "before reject");
        game.remote_reject_container(7);
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        open(game, chest, "before dimension change");
        spawn_menu_test(game);
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        open(game, chest, "before lectern");
        snapshot(game);
        open(game, lectern, "lectern");
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        game.remote_lectern_page(1);
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        game.handle_packet(C::ContainerClose(play::ContainerClose { container: 7 }))
            .unwrap();
        assert!(
            game.remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .is_none()
        );
        assert!(game.test_observed_title().is_none());
    });
}
/// A server container close over a shown mod screen: the menu is
/// detached for the screen before the live menu clears, so when a
/// `screen_opening` hook vetoes taking the screen down, its menu reads
/// and title stay live (during the vetoed close itself, after it, and in
/// the frame's observed title) while gameplay treats the menu as closed
/// and the screen's button and slot submits against it are refused. The
/// snapshot drops when the screen is finally removed, by a later close
/// or by a close nothing vetoes. A replacement menu opening over the kept
/// screen drops it too (a later non-detaching close resurrects nothing),
/// and with no connection it serves nothing.
#[test]
#[ignore = "daily"]
fn a_vetoed_container_close_keeps_a_mod_screens_menu_reads_but_refuses_submits() {
    use horizon_client::menu::Input;
    use mod_api::{ClientHost, Hooks, ModEntry, ScreenOpening, ScreenOpeningEvent};
    use mod_platform::testing::with_mods;
    use std::sync::Mutex;

    /// Vetoes every screen change while armed, recording the current
    /// screen's title as the opening hook sees it.
    struct Keeper {
        armed: Arc<Mutex<bool>>,
        titles: Arc<Mutex<Vec<Option<String>>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Keeper {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            self.titles
                .lock()
                .unwrap()
                .push(event.current.title.map(|title| title.plain()));
            self.armed.lock().unwrap().then_some(ScreenOpening::Cancel)
        }
    }

    let armed = Arc::new(Mutex::new(false));
    let titles = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new(
        "keeper",
        Box::new(Keeper {
            armed: armed.clone(),
            titles: titles.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "detached-menu-test").unwrap();
            let chest = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:menu")
                .unwrap()
                .id("minecraft:generic_9x3")
                .unwrap();
            let open_chest = |game: &mut Game<'_>, title: &str| {
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container: 7,
                    menu: chest,
                    title: Tag::String(title.into()),
                }))
                .unwrap();
            };
            let close_chest = |game: &mut Game<'_>| {
                game.handle_packet(C::ContainerClose(play::ContainerClose { container: 7 }))
                    .unwrap();
            };
            open_chest(game, "Chest");
            assert_eq!(game.screen, super::super::Screen::Inventory);
            let title_before = game
                .remote
                .as_ref()
                .unwrap()
                .shared_menu_title_snapshot()
                .unwrap();
            // The mod's own screen shows over the chest menu.
            game.screen = Screen::Mod;
            game.native_mod_screen = Some("keeper".into());

            // The server closes the container; the hook vetoes taking
            // the mod screen down to the world.
            *armed.lock().unwrap() = true;
            close_chest(game);
            assert_eq!(game.screen, super::super::Screen::Mod);
            assert_eq!(game.mod_screen(), Some("keeper"));
            // During the vetoed close the hook still saw the title.
            assert_eq!(
                titles.lock().unwrap().last().cloned(),
                Some(Some("Chest".to_owned()))
            );
            // Gameplay treats the menu as closed...
            assert_eq!(game.remote_menu(), (0, "inventory".to_owned()));
            assert!(game.remote.as_ref().unwrap().menu.as_ref().is_none());
            // ...but the shown screen's reads and title stay live.
            assert_eq!(game.remote_menu_type(), Some("minecraft:generic_9x3"));
            assert_eq!(game.screen_title().as_deref(), Some("Chest"));
            assert!(Arc::ptr_eq(
                &game.test_observed_title().unwrap(),
                &title_before
            ));
            assert!(game.mod_screen_detached_menu.is_some());
            // Its submits against the closed menu are refused.
            assert!(!game.remote_button_click(0));
            assert!(!game.remote_menu_ops(&[(Some(0), 0, Input::Pickup)]));
            assert!(!game.remote_quick_move_unpredicted(0));

            // Without a connection the snapshot serves nothing: a left
            // server's menu is not this screen's to read.
            let remote = game.remote.take();
            assert!(game.detached_menu().is_none());
            assert_eq!(game.screen_title(), None);
            assert_eq!(game.remote_menu_type(), None);
            game.remote = remote;
            assert_eq!(game.screen_title().as_deref(), Some("Chest"));

            // A new menu opening over the kept screen drops the old
            // snapshot, so closing that menu by a non-detaching path
            // resurrects nothing.
            open_chest(game, "Second");
            assert_eq!(game.screen, super::super::Screen::Mod);
            assert!(game.mod_screen_detached_menu.is_none());
            assert_eq!(game.screen_title().as_deref(), Some("Second"));
            game.remote_close_container();
            assert!(game.mod_screen_detached_menu.is_none());
            assert_eq!(game.screen_title(), None);
            assert_eq!(game.remote_menu_type(), None);

            // A later close removes the screen: the snapshot drops.
            *armed.lock().unwrap() = false;
            game.close_mod_screen();
            assert_eq!(game.screen, super::super::Screen::Playing);
            assert!(game.mod_screen_detached_menu.is_none());
            assert_eq!(game.remote_menu_type(), None);
            assert_eq!(game.screen_title(), None);
            assert!(game.test_observed_title().is_none());

            // A close nothing vetoes removes the screen and drops the
            // snapshot in the removal path, the hook having seen the
            // title during the close.
            open_chest(game, "Again");
            game.screen = Screen::Mod;
            game.native_mod_screen = Some("keeper".into());
            titles.lock().unwrap().clear();
            close_chest(game);
            assert_eq!(game.screen, super::super::Screen::Playing);
            assert_eq!(game.mod_screen(), None);
            assert_eq!(
                titles.lock().unwrap().last().cloned(),
                Some(Some("Again".to_owned()))
            );
            assert!(game.mod_screen_detached_menu.is_none());
            assert_eq!(game.screen_title(), None);
            assert_eq!(game.remote_menu_type(), None);
        });
    });
}

#[test]
#[ignore = "daily"]
fn stopping_a_retained_client_dig_aborts_only_once() {
    use crate::game::{Hit, native_entity_refs::tests::with_client_game};
    use mod_api::{
        ClientHost, ClientMiningPredictEvent, ClientPacketSendEvent, Flow, Hooks, ModEntry,
    };
    use mod_platform::testing::with_mods;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountActions {
        packets: Arc<AtomicUsize>,
        vetoes: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for CountActions {
        fn client_mining_predict(
            &self,
            _: &dyn ClientHost,
            event: &mut ClientMiningPredictEvent,
        ) -> Flow {
            assert!(!event.prediction.starting);
            assert_eq!(event.prediction.pos, [0, 64, 0]);
            assert!(event.prediction.progress > 0.5);
            self.vetoes.fetch_add(1, Ordering::Relaxed);
            Flow::Cancel
        }

        fn client_packet_send(
            &self,
            _: &dyn ClientHost,
            event: &mut ClientPacketSendEvent<'_>,
        ) -> Flow {
            if event.packet.id.path() == "player_action" {
                self.packets.fetch_add(1, Ordering::Relaxed);
            }
            Flow::Continue
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let vetoes = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new(
        "count_actions",
        Box::new(CountActions {
            packets: count.clone(),
            vetoes: vetoes.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "MiningTest").unwrap();
            let pos = [0, 64, 0];
            game.set_mode_id(0);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.5)).unwrap());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(0, 64, 0, stone).unwrap();
            game.crosshair
                .block
                .set(crate::game::client_targeting::Pick::Fixed(Some(Hit {
                    pos,
                    face: [0, 1, 0],
                    point: [0.5, 65.0, 0.5],
                    inside: false,
                })));
            let held = game.main_hand_key();
            let remote = game.remote.as_mut().unwrap();
            remote.destroying = Some((pos, 1, 0.5));
            remote.destroying_item = held;
            remote.is_destroying = true;
            game.remote_continue_attack(true);
            assert_eq!(vetoes.load(Ordering::Relaxed), 1);
            let remote = game.remote.as_ref().unwrap();
            assert!(remote.is_destroying);
            assert_eq!(remote.destroying, Some((pos, 1, 0.5)));
            assert_eq!(count.load(Ordering::Relaxed), 0);
            game.remote_continue_attack(false);
            game.remote_continue_attack(false);
            assert_eq!(
                game.remote.as_ref().unwrap().destroying,
                Some((pos, 1, 0.0))
            );
        })
    });
    assert_eq!(count.load(Ordering::Relaxed), 1);
}
/// The remote player animation uses the scoped item answer once per tick.
#[test]
#[ignore = "daily"]
fn remote_player_use_animation_dispatches_once() {
    use mod_api::{Hooks, Host, ItemPart, ModEntry, Mods, Registrar, UseAnimationV2Event};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Clone)]
    struct Part(Arc<AtomicUsize>);
    #[mod_api::horizon_part]
    impl ItemPart for Part {
        fn use_animation_v2(&self, _: &dyn Host, event: &mut UseAnimationV2Event<'_>) {
            self.0.fetch_add(1, Ordering::Relaxed);
            *event.animation = mod_api::UseAnimation::Drink;
        }
    }
    struct Mod(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let item = r.item_key("minecraft:bow");
            r.item_part(item, Part(self.0.clone()));
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mods: Mods = vec![ModEntry::new(
        "remote_animation",
        Box::new(Mod(calls.clone())),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "animation-client").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.entity_id = 42;
            remote.level_players.insert(66, 789);
            let kind = remote.player_type.as_ref().unwrap().clone();
            let mut mob = Mob::new(66, kind, Vec3::ZERO, 0.0);
            mob.extra.using_item = 1;
            mob.extra.set_slot_stack(
                horizon_items::equipment::MAINHAND,
                Some(ItemStack::new("minecraft:bow", 1)),
            );
            game.mobs.push(mob);
            game.tick_remote_entities(false);
            assert_eq!(
                game.mobs[0].extra.use_animation,
                mod_api::UseAnimation::Drink
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        });
    });
}

/// After `ClientboundUpdateAttributes`, the local player's `LivingRef`
/// reads its attribute value, base, modifiers and attribute list from the
/// client's own copy of the synced instances. A mob the server tracks
/// keeps no attribute state of its own on the client, so its reads are
/// `None` there.
#[test]
#[ignore = "daily"]
fn update_attributes_answers_the_local_players_living_reads() {
    use horizon_protocol::buf::Reader;

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "attributes-client").unwrap();
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player.as_mut().unwrap().entity_id = 42;
        game.mobs.push(Mob::new(60, zombie, Vec3::ZERO, 0.0));
        let remote = game.remote.as_mut().unwrap();
        remote.entity_id = 42;
        remote.logged_in = true;
        remote.entities.insert(
            60,
            super::Tracked {
                kind: "minecraft:zombie".into(),
                uuid: 0,
                position: [0.0; 3],
                codec_base: [0.0; 3],
                silent: false,
                spawn_data: 0,
                vehicle: None,
                pose: mod_api::Pose::Standing,
                size_answer: None,
                tick_count: 0,
            },
        );

        let health = "minecraft:max_health";
        let living = game.living(game.entity(42).unwrap()).unwrap();
        // Before the server says anything, the client's own map holds the
        // type's defaults, as a vanilla client's does before its sync.
        assert_eq!(living.attribute_value(game, health), Some(20.0));
        assert_eq!(living.attribute_modifiers(game, health), Some(Vec::new()));

        let registry_id = game.motion.attributes.id(health).unwrap().registry_id();
        let packet = C::UpdateAttributes(play::UpdateAttributes {
            id: 42,
            values: vec![play::AttributeSnapshot {
                attribute: registry_id,
                base: 30.0,
                modifiers: vec![play::AttributeModifier {
                    id: "test:bonus".into(),
                    amount: 5.0,
                    operation: 0,
                }],
            }],
        });
        let body = packet.encode();
        let mut reader = Reader::new(&body);
        let id = reader.varint().unwrap();
        game.handle_packet(C::decode(id, reader.rest()).unwrap())
            .unwrap();

        assert_eq!(living.attribute_value(game, health), Some(35.0));
        assert_eq!(living.attribute_base(game, health), Some(30.0));
        assert_eq!(
            living.attribute_modifiers(game, health),
            Some(vec![mod_api::AttributeModifier::new(
                mod_api::Identifier::parse("test:bonus").unwrap(),
                5.0,
                mod_api::AttributeOperation::AddValue,
            )])
        );
        let listed = living.attributes(game).unwrap();
        assert!(listed.contains(&mod_api::Identifier::parse(health).unwrap()));

        // The mob's attributes are the server's business: no client state,
        // no read.
        let mob = mod_api::LivingRef::new(game.entity(60).unwrap());
        assert_eq!(mob.attribute_value(game, health), None);
        assert_eq!(mob.attribute_base(game, health), None);
        assert_eq!(mob.attribute_modifiers(game, health), None);
        assert_eq!(mob.attributes(game), None);
    });
}

/// Sleeping metadata and the local tick use the loaded bed's shape, not
/// a red-bed constant. Missing client data must not replace a server pose
/// or decide to wake the player.
#[test]
#[ignore = "daily"]
fn client_sleep_metadata_and_tick_preserve_shape_and_authoritative_positions() {
    use horizon_protocol::buf::Reader;

    let deliver = |game: &mut super::super::Game<'_>, packet: C| {
        let body = packet.encode();
        let mut reader = Reader::new(&body);
        let id = reader.varint().unwrap();
        game.handle_packet(C::decode(id, reader.rest()).unwrap())
            .unwrap();
    };
    let metadata = |id, bed: Option<[i32; 3]>| {
        C::SetEntityData(play::SetEntityData {
            id,
            values: vec![
                (
                    6,
                    serializer::POSE,
                    Value::Id(if bed.is_some() { 2 } else { 0 }),
                ),
                (14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(bed)),
            ],
        })
    };
    let teleport = |position: Vec3| {
        C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [position.x, position.y, position.z],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 30.0,
            relatives: 0,
        })
    };

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, server) = Pipe::pair();
        game.connect_local(client, "sleep-client").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.loaded_sent = true;
        remote.entity_id = 42;
        remote.level_players.insert(66, 789);
        let kind = remote.player_type.as_ref().unwrap().clone();
        let authoritative = Vec3::new(8.5, 70.0, 8.5);
        game.player = Some(PlayerMotion::new(game.motion, authoritative).unwrap());
        game.mobs.push(Mob::new(66, kind, authoritative, 0.0));
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        let registry = &game.pack.assets.registry.clone();
        let air = registry.default_state("minecraft:air").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();

        // Straw's foot is 4/16 high; red's shape is 9/16. These expected
        // positions are independent of sleeping_position and its helpers.
        for (name, complete, head, expected) in [
            (
                "minecraft:straw_bed",
                true,
                [5, 64, 5],
                Some(Vec3::new(5.5, 64.375, 5.5)),
            ),
            (
                "minecraft:red_bed",
                true,
                [5, 64, 5],
                Some(Vec3::new(5.5, 64.6875, 5.5)),
            ),
            ("minecraft:straw_bed", false, [5, 64, 5], None),
            ("minecraft:stone", false, [5, 64, 5], None),
            ("minecraft:straw_bed", false, [37, 64, 5], None),
        ] {
            let case = (name, complete, head);
            game.world.set(5, 64, 5, air).unwrap();
            game.world.set(5, 64, 6, air).unwrap();
            if head[0] == 5 {
                let state = if name == "minecraft:stone" {
                    stone
                } else {
                    registry
                        .resolve(&horizon_world::chunk::BlockState {
                            name: name.into(),
                            properties: [
                                ("facing", "north"),
                                ("occupied", "false"),
                                ("part", "head"),
                            ]
                            .into_iter()
                            .map(|(k, v)| (k.into(), v.into()))
                            .collect(),
                        })
                        .unwrap()
                };
                game.world.set(5, 64, 5, state).unwrap();
                if complete {
                    let mut foot = registry.state(state).unwrap().clone();
                    foot.properties.insert("part".into(), "foot".into());
                    game.world
                        .set(5, 64, 6, registry.id(&foot).unwrap())
                        .unwrap();
                }
            } else {
                assert!(!game.world.chunks.contains_key(&(2, 0)));
            }
            deliver(game, teleport(authoritative));
            let other = game.mob_index.get_mut(&mut game.mobs, 66).unwrap();
            other.position = authoritative;
            other.previous = authoritative;
            other.head_pitch = 30.0;
            other.previous_head_pitch = 30.0;
            game.sleep_timer = 17;
            deliver(game, metadata(66, Some(head)));
            deliver(game, metadata(42, Some(head)));
            let at = expected.unwrap_or(authoritative);
            assert_eq!(
                game.player.as_ref().unwrap().position,
                at,
                "own metadata: {case:?}"
            );
            assert_eq!(game.previous_position, at, "own old position: {case:?}");
            let other = game.mob_index.get(&game.mobs, 66).unwrap();
            assert_eq!(other.position, at, "other metadata: {case:?}");
            assert_eq!(other.previous, at, "other old position: {case:?}");
            assert_eq!((other.head_pitch, other.previous_head_pitch), (0.0, 0.0));
            // LivingEntity.getBedOrientation: the bed's, whole or not, and
            // null where the client has no bed (`bed_facing_code`).
            let bed = name != "minecraft:stone" && head[0] == 5;
            assert_eq!(
                other.extra.ints[1],
                if bed { 1 } else { 5 },
                "bed orientation: {case:?}"
            );
            assert_eq!(game.sleeping, Some(head));
            assert_eq!(game.sleep_timer, 0);

            // A correct authoritative teleport cannot be overwritten by
            // the next sleeping tick, even while this client's bed is absent.
            deliver(game, teleport(at));
            game.player.as_mut().unwrap().velocity = Vec3::new(0.3, -0.4, 0.2);
            for timer in 1..=2 {
                game.tick_remote_player(true, false).unwrap();
                assert_eq!(game.sleep_timer, timer, "local tick must execute: {case:?}");
                assert_eq!(game.sleeping, Some(head));
                let player = game.player.as_ref().unwrap();
                assert_eq!(player.position, at, "own tick: {case:?}");
                assert_eq!(player.velocity, Vec3::ZERO);
                assert_eq!(player.pitch, 0.0);
                assert_eq!(
                    game.mob_index.get(&game.mobs, 66).unwrap().position,
                    at,
                    "other tick: {case:?}"
                );
            }

            deliver(game, metadata(66, None));
            deliver(game, metadata(42, None));
            assert_eq!(game.sleeping, None);
            assert_eq!(
                game.player.as_ref().unwrap().position,
                at,
                "clearing metadata does not relocate"
            );
            let other = game.mob_index.get(&game.mobs, 66).unwrap();
            assert_eq!(other.position, at);
            assert_eq!(other.extra.ints[1], 0);
            assert_eq!(other.extra.synced_pose, 0);
            deliver(game, C::Animate(play::Animate { id: 42, action: 0 }));
            assert_eq!(game.sleep_timer, 100);
            let wake = Vec3::new(9.5, 70.1, 9.5);
            deliver(game, teleport(wake));
            assert_eq!(game.player.as_ref().unwrap().position, wake);
            game.tick_remote_player(true, false).unwrap();
            assert_eq!(game.sleeping, None);
            assert_eq!(game.sleep_timer, 101);
            let player = game.player.as_ref().unwrap();
            assert_eq!(
                (player.position.x, player.position.z),
                (wake.x, wake.z),
                "wake tick must not snap to bed: {case:?}"
            );
        }
        server.shutdown();
    });
}

/// `ClientChatReceivedEvent`: a mod's replacement is the line the chat
/// shows, a cancelled system line never shows, and a cancelled message
/// held by Chat Delay lets the next one through in the same tick.
#[test]
#[ignore = "daily"]
fn mods_replace_and_cancel_received_chat() {
    struct Censor;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Censor {
        fn client_chat_received(
            &self,
            _: &mut dyn mod_api::ClientHost,
            event: &mut mod_api::ClientChatReceivedEvent<'_>,
        ) -> mod_api::Flow {
            use mod_api::text::TextContent;
            let text = match &event.message.content {
                TextContent::Literal(text) => text,
                // Player chat arrives decorated with the sender and message.
                TextContent::Translatable { key, arguments, .. } if key == "chat.type.text" => {
                    let TextContent::Literal(text) = &arguments[1].content else {
                        panic!("expected literal player message fixture");
                    };
                    text
                }
                _ => return mod_api::Flow::Continue,
            };
            if text.contains("drop") {
                return mod_api::Flow::Cancel;
            }
            // A system line carries no player message, so only it gets the tag.
            if event.system && event.player_message.is_none() {
                *event.message = mod_api::Text::literal(format!("[server] {text}"));
            }
            mod_api::Flow::Continue
        }
    }
    mod_platform::__private::install(Arc::from([mod_api::ModEntry::new(
        "test-chat-received",
        Box::new(Censor),
    )]));

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ChatTest").unwrap();
        let lines = |game: &super::super::Game| -> Vec<String> {
            let chat = &game.remote.as_ref().unwrap().chat;
            chat.iter().map(|(line, _)| line.clone()).collect()
        };
        let system = |content: &str, overlay| {
            C::SystemChat(play::SystemChat {
                content: Tag::String(content.into()),
                overlay,
            })
        };
        horizon_narrator::set_status(horizon_narrator::Status::All);
        game.handle_packet(system("hello", false)).unwrap();
        game.handle_packet(system("drop me", false)).unwrap();
        assert_eq!(lines(game), ["[server] hello"]);
        game.handle_packet(system("bar hello", true)).unwrap();
        let bar = game.titles.overlay.as_ref().unwrap().plain();
        assert_eq!(bar, "[server] bar hello");
        // The narrator says what the server sent, not what the mod shows, and nothing it dropped.
        let mut said = horizon_narrator::recent();
        said.retain(|line| line.contains("hello") || line.contains("drop me"));
        assert_eq!(said, ["hello", "bar hello"]);

        game.settings.chat_delay = 1.0;
        let disguised = |message: &str| {
            C::DisguisedChat(play::DisguisedChat {
                message: Tag::String(message.into()),
                chat_type: play::ChatTypeBound {
                    chat_type: play::ChatTypeHolder::Registry(0),
                    name: Tag::String("Steve".into()),
                    target: None,
                },
            })
        };
        game.handle_packet(disguised("drop this")).unwrap();
        game.handle_packet(disguised("hi")).unwrap();
        assert_eq!(lines(game).len(), 1, "Chat Delay holds both");
        game.tick_chat_queue();
        let shown = lines(game);
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert!(
            shown[1].contains("hi") && !shown[1].contains("drop"),
            "{shown:?}"
        );
    });
}

/// `ChatListener.handleSystemMessage`: with Hide Matched Names on (its default), a system
/// line's `<Name>` is matched against the player list's discovered names, and a hidden
/// player's line is dropped even after their player-list entry is gone.
#[test]
#[ignore = "daily"]
fn hide_matched_names_drops_hidden_players_system_chat() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "hide-matched-names").unwrap();
        let alex = 0x1111_2222_3333_4444_5555_6666_7777_8888u128;
        game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1,
            entries: vec![play::PlayerInfo {
                uuid: alex,
                name: Some("Alex".into()),
                ..Default::default()
            }],
        }))
        .unwrap();
        let lines = |game: &super::super::Game| -> Vec<String> {
            game.remote
                .as_ref()
                .unwrap()
                .chat
                .iter()
                .map(|(line, _)| line.clone())
                .collect()
        };
        let system = |content: &str| {
            C::SystemChat(play::SystemChat {
                content: Tag::String(content.into()),
                overlay: false,
            })
        };
        game.settings.file.set(
            "hideMatchedNames",
            horizon_client::options_file::V::Bool(true),
        );
        game.social.hidden.insert(alex);
        game.handle_packet(system("<Alex> hello")).unwrap();
        assert!(lines(game).is_empty(), "a hidden player's line is dropped");

        // `discoveredNamesToUUID` keeps the name after the player list removes the entry.
        game.handle_packet(C::PlayerInfoRemove(play::PlayerInfoRemove {
            uuids: vec![alex],
        }))
        .unwrap();
        game.handle_packet(system("<Alex> still there")).unwrap();
        assert!(lines(game).is_empty(), "the name outlives the list entry");

        // Turning the option off shows the line; a player who is not hidden always shows.
        game.settings.file.set(
            "hideMatchedNames",
            horizon_client::options_file::V::Bool(false),
        );
        game.handle_packet(system("<Alex> hello")).unwrap();
        game.handle_packet(system("<Steve> hi")).unwrap();
        assert_eq!(lines(game), ["<Alex> hello", "<Steve> hi"]);
    });
}

#[test]
#[ignore = "daily"]
fn mod_chat_needs_a_joined_player_and_what_the_chat_option_allows() {
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "/warp spawn").is_err());
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ChatTest").unwrap();
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "/warp spawn").is_err());
        game.remote.as_mut().unwrap().joined = true;
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "  ").is_err());
        // Full, then Commands Only, then Hidden.
        game.settings.chat_visibility = 0;
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "hello").is_ok());
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "/warp spawn").is_ok());
        game.settings.chat_visibility = 1;
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "hello").is_err());
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "/warp spawn").is_ok());
        game.settings.chat_visibility = 2;
        assert!(mod_api::prelude::NetworkClientHost::send_chat(game, "/warp spawn").is_err());
    });
}

/// `ChatComponent.addClientSystemMessage`: the line joins this client's
/// chat history and no packet leaves for the server.
#[test]
#[ignore = "daily"]
fn a_mod_chat_line_shows_locally_and_sends_nothing() {
    use horizon_protocol::connection::Connection;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, server) = Pipe::pair();
        game.connect_local(client, "ChatLineTest").unwrap();
        // Whatever connecting wrote is not this line's; drain it until the
        // client waits for the login answer, so the check below is about
        // `chat_line` alone.
        let (mut reader, _writer) = Connection::local(server).split();
        reader
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        while reader.recv().is_ok() {}
        mod_api::prelude::NetworkClientHost::chat_line(game, mod_api::Text::literal("local only"))
            .unwrap();
        let history: Vec<_> = game
            .remote
            .as_ref()
            .unwrap()
            .chat
            .iter()
            .map(|(line, _)| line.clone())
            .collect();
        assert_eq!(history, ["local only"]);
        assert!(
            reader.recv().unwrap_err().is_timed_out(),
            "a local chat line sends nothing to the server"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_mods_tagged_chat_line_replaces_and_removes_on_the_windows_own_chat() {
    use horizon_client::{
        chat::{ChatAbilities, ChatVisibility},
        crash::{ModCall, enter_native_mod},
    };
    use mod_api::prelude::NetworkClientHost;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.ui.chat.clear();
        // Hidden chat visibility still lets a client mod's own lines through.
        game.ui.chat.set_abilities(
            &game.gui.atlas.font,
            ChatAbilities::new(ChatVisibility::Hidden),
        );
        let received_before = game.ui.chat.received;

        // Outside a mod call: chat_line_tagged adds an untagged line; chat_remove_tagged returns 0.
        NetworkClientHost::chat_line_tagged(game, "status", mod_api::Text::literal("outside"))
            .unwrap();
        assert_eq!(NetworkClientHost::chat_remove_tagged(game, "status"), 0);

        {
            let _a = enter_native_mod(ModCall {
                id: "mod_a",
                hook: "client_tick_post",
                part: None,
            });
            NetworkClientHost::chat_line(game, mod_api::Text::literal("untagged")).unwrap();
            NetworkClientHost::chat_line_tagged(game, "status", mod_api::Text::literal("a 1"))
                .unwrap();
        }
        {
            let _b = enter_native_mod(ModCall {
                id: "mod_b",
                hook: "client_tick_post",
                part: None,
            });
            NetworkClientHost::chat_line_tagged(game, "status", mod_api::Text::literal("b 1"))
                .unwrap();
        }
        {
            let _a = enter_native_mod(ModCall {
                id: "mod_a",
                hook: "client_tick_post",
                part: None,
            });
            NetworkClientHost::chat_line_tagged(game, "status", mod_api::Text::literal("a 2"))
                .unwrap();
        }

        assert_eq!(
            game.ui.chat.recent_lines(10),
            ["b 1", "a 2", "untagged", "outside"]
        );
        assert_eq!(game.ui.chat.received - received_before, 5);

        {
            let _a = enter_native_mod(ModCall {
                id: "mod_a",
                hook: "client_tick_post",
                part: None,
            });
            assert_eq!(NetworkClientHost::chat_remove_tagged(game, "status"), 1);
            assert_eq!(NetworkClientHost::chat_remove_tagged(game, "status"), 0);
        }

        assert_eq!(
            game.ui.chat.recent_lines(10),
            ["b 1", "untagged", "outside"]
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_mods_tagged_chat_line_replaces_and_removes_on_a_connections_chat() {
    use horizon_client::crash::{ModCall, enter_native_mod};
    use mod_api::prelude::NetworkClientHost;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "TaggedChatTest").unwrap();
        let received_before = game.ui.chat.received;
        let remote_before = game.remote.as_ref().unwrap().chat_received;

        {
            let _a = enter_native_mod(ModCall {
                id: "mod_a",
                hook: "client_tick_post",
                part: None,
            });
            NetworkClientHost::chat_line_tagged(game, "altar", mod_api::Text::literal("LP 10"))
                .unwrap();
        }
        {
            let _b = enter_native_mod(ModCall {
                id: "mod_b",
                hook: "client_tick_post",
                part: None,
            });
            NetworkClientHost::chat_line_tagged(game, "altar", mod_api::Text::literal("B 1"))
                .unwrap();
        }
        {
            let _a = enter_native_mod(ModCall {
                id: "mod_a",
                hook: "client_tick_post",
                part: None,
            });
            NetworkClientHost::chat_line_tagged(game, "altar", mod_api::Text::literal("LP 20"))
                .unwrap();
        }

        assert_eq!(game.ui.chat.recent_lines(10), ["B 1", "LP 20"]);
        assert_eq!(game.ui.chat.received - received_before, 3);
        let remote = game.remote.as_ref().unwrap();
        assert_eq!(remote.chat_received - remote_before, 3);
        let recorded: Vec<_> = remote.chat.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(recorded, ["LP 10", "B 1", "LP 20"]);

        {
            let _a = enter_native_mod(ModCall {
                id: "mod_a",
                hook: "client_tick_post",
                part: None,
            });
            assert_eq!(NetworkClientHost::chat_remove_tagged(game, "altar"), 1);
        }
        assert_eq!(game.ui.chat.recent_lines(10), ["B 1"]);
    });
}

/// `ClientPacketListener.handleGameEvent`'s DEMO_EVENT: parameter 0 opens the
/// demo intro popup, 103 adds the inventory help line with the player's own key.
#[test]
#[ignore = "daily"]
fn a_demo_server_opens_the_intro_and_adds_its_help_lines() {
    use horizon_protocol::packets::play::GameEvent;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "DemoTest").unwrap();
        game.handle_packet(C::GameEvent(GameEvent {
            event: 5,
            param: 0.0,
        }))
        .unwrap();
        assert!(game.screen == Screen::DemoIntro, "the intro opens");
        game.close_demo_intro();
        game.settings.keys.set("key.inventory", "key.keyboard.i");
        game.handle_packet(C::GameEvent(GameEvent {
            event: 5,
            param: 103.0,
        }))
        .unwrap();
        let history: Vec<_> = game
            .remote
            .as_ref()
            .unwrap()
            .chat
            .iter()
            .map(|(line, _)| line.clone())
            .collect();
        assert_eq!(history, ["Use the I key to open your inventory"]);
    });
}

/// An unsupported `OpenScreen` retires the previous client menu (the server
/// is told its window closed), but an unsupported mount packet does not:
/// vanilla `handleMountScreenOpen` sets no screen and no menu for an entity
/// that is no horse or nautilus, so the open menu, its carried stack and its
/// screen all stay, and only the packet's own container is closed.
#[test]
#[ignore = "daily"]
fn a_rejected_open_screen_retires_the_previous_menu_but_a_rejected_mount_does_not() {
    use horizon_protocol::packets::play::{MountScreenOpen, OpenScreen};

    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(41, zombie, Vec3::new(0.5, 64.0, 0.5), 0.0));
        // Clear anything connecting and spawning queued, so the closes
        // collected below are only the ones these packets answer with.
        reader
            .set_read_timeout(Some(std::time::Duration::from_millis(200)))
            .unwrap();
        while reader.recv().is_ok() {}
        let open_previous = |game: &mut Game<'_>| {
            let remote = game.remote.as_mut().unwrap();
            remote.menu.set(Some((7, "minecraft:generic_9x3".into())));
            let generation = remote.menu.generation;
            game.set_screen(Screen::Inventory);
            game.carried = Some(ItemStack::new("minecraft:stone", 1));
            generation
        };
        let generation = open_previous(game);
        game.handle_packet(C::OpenScreen(OpenScreen {
            container: 7,
            menu: -1,
            title: Tag::String("unsupported".into()),
        }))
        .unwrap();
        let remote = game.remote.as_ref().unwrap();
        assert!(remote.menu.as_ref().is_none());
        assert_ne!(remote.menu.generation, generation);
        assert!(game.carried.is_none());
        assert!(game.screen == Screen::Playing);

        let generation = open_previous(game);
        for entity in [4242, 41] {
            game.handle_packet(C::MountScreenOpen(MountScreenOpen {
                container: 9,
                columns: 3,
                entity,
            }))
            .unwrap();
            let remote = game.remote.as_ref().unwrap();
            assert_eq!(
                remote.menu.as_ref().map(|(id, name)| (*id, name.as_str())),
                Some((7, "minecraft:generic_9x3")),
                "entity {entity}: the open menu was replaced"
            );
            assert_eq!(remote.menu.generation, generation);
            assert_eq!(game.mount_menu_columns(), None);
            assert_eq!(game.carried, Some(ItemStack::new("minecraft:stone", 1)));
            assert!(game.screen == Screen::Inventory);
        }
        // The server is told only about the rejected windows: the open
        // screen's close, then one close per rejected mount packet (9).
        reader
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let mut closes = Vec::new();
        while let Ok((id, body)) = reader.recv() {
            if let play::Serverbound::ContainerClose(close) =
                play::Serverbound::decode(id, &body).unwrap()
            {
                closes.push(close.container);
            }
        }
        assert_eq!(closes, [7, 9, 9]);
    });
}

/// `ClientPacketListener.handleMountScreenOpen` with nine columns: the
/// packet's count is kept whole (vanilla sizes the mount container as
/// `columns * 3`), so every chest slot past the fifth column is present,
/// positioned and reachable over the wire.
#[test]
#[ignore = "daily"]
fn a_remote_mount_screen_with_nine_columns_keeps_every_chest_slot() {
    use super::super::mount_menu::CHEST;
    use horizon_protocol::packets::play::MountScreenOpen;

    with_game(|game| {
        let (_reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:donkey")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(40, kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
        game.handle_packet(C::MountScreenOpen(MountScreenOpen {
            container: 9,
            columns: 9,
            entity: 40,
        }))
        .unwrap();
        assert_eq!(game.mount_menu_columns(), Some(9));
        assert_eq!(game.remote_menu_type(), Some("horizon:mount9"));
        // A donkey shows its saddle slot and no body slot: 36 player slots,
        // the saddle, and 9 columns by 3 rows of chest.
        assert_eq!(game.mount_slot_count(), Some(36 + 1 + 27));
        let slots = game.mount_slots().unwrap();
        for i in 0..27 {
            assert!(slots.contains(&(CHEST + i)), "chest slot {i} not present");
        }
        assert_eq!(game.mount_slot_position(CHEST + 26), Some((224.0, 54.0)));
        assert_eq!(game.mount_slot_position(CHEST + 8), Some((224.0, 18.0)));
        assert_eq!(game.mount_slot_position(CHEST + 27), None);
        // The last chest slot stores and reads back, locally and over the
        // wire (menu slot 2 + 26); past the chest is the scratch slot.
        *game.mount_slot_mut(CHEST + 26) = Some(ItemStack::new("minecraft:diamond", 3));
        assert_eq!(
            game.mount_slot(CHEST + 26),
            &Some(ItemStack::new("minecraft:diamond", 3))
        );
        game.set_menu_slot(9, 28, Some(ItemStack::new("minecraft:emerald", 1)));
        assert_eq!(
            game.mount_slot(CHEST + 26),
            &Some(ItemStack::new("minecraft:emerald", 1))
        );
        assert!(game.mount_slot(CHEST + 27).is_none());
    });
}

/// `handleSetSpawn` keeps the spawn's dimension, so a compass points at a spawn
/// outside the Overworld.
#[test]
#[ignore = "daily"]
fn a_servers_spawn_keeps_its_dimension_for_the_compass() {
    use horizon_protocol::packets::play::{GlobalPos, SetDefaultSpawnPosition};
    with_game(|game| {
        let (_reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        // The Nether's spawn lies outside the border of the level the player is in.
        game.border.set_size(100.0);
        for (dimension, pos) in [
            ("minecraft:the_nether", [500, 70, -900]),
            ("minecraft:overworld", [5, 70, -9]),
        ] {
            // The level state is kept for a frame.
            game.frames += 1;
            game.handle_packet(C::SetDefaultSpawnPosition(SetDefaultSpawnPosition {
                pos: GlobalPos {
                    dimension: dimension.into(),
                    pos,
                },
                yaw: 0.0,
                pitch: 0.0,
            }))
            .unwrap();
            let target = game.with_item_level(|level| level.respawn.clone()).unwrap();
            assert_eq!((&*target.dimension, target.pos), (dimension, pos));
        }
    });
}

/// A remote mount packet with zero or negative columns opens a mount menu
/// with no chest (vanilla adds chest slots only for a positive count), and
/// an absurd count is held in bounds: none of them divides by zero, indexes
/// past the chest storage, or panics in layout.
#[test]
#[ignore = "daily"]
fn a_remote_mount_screen_with_zero_negative_or_absurd_columns_opens_safely() {
    use super::super::mount_menu::CHEST;
    use horizon_protocol::packets::play::MountScreenOpen;

    with_game(|game| {
        let (_reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:donkey")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(40, kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
        for (columns, expected) in [(0, 0usize), (-3, 0), (i32::MAX, 85)] {
            game.handle_packet(C::MountScreenOpen(MountScreenOpen {
                container: 9,
                columns,
                entity: 40,
            }))
            .unwrap();
            assert_eq!(
                game.mount_menu_columns(),
                Some(expected),
                "columns {columns}"
            );
            // A donkey's saddle is the one extra slot past the player's 36.
            assert_eq!(game.mount_slot_count(), Some(37 + expected * 3));
            if expected == 0 {
                assert_eq!(game.mount_slot_position(CHEST), None);
                assert!(!game.mount_slots().unwrap().contains(&CHEST));
            } else {
                assert_eq!(game.mount_slot_position(CHEST), Some((80.0, 18.0)));
                assert!(game.mount_slot_position(CHEST + expected * 3 - 1).is_some());
                assert_eq!(game.mount_slot_position(CHEST + expected * 3), None);
            }
            // Reads and writes past the chest storage fall to the scratch
            // slot instead of panicking.
            assert!(game.mount_slot(CHEST + expected * 3).is_none());
            let _ = game.mount_slot_mut(CHEST + expected * 3 + 1000);
        }
    });
}

/// `LivingEntity.handleEntityEvent(55)` is `swapHandItems`: the whole
/// stacks trade hands, not just their ids.
#[test]
#[ignore = "daily"]
fn the_hand_swap_event_keeps_whole_stacks() {
    use horizon_items::equipment::{MAINHAND, OFFHAND};
    use horizon_protocol::packets::play::EntityEvent;

    with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.damage = 40;
        sword.data_mut().custom_name = Some(Tag::String("Biter".into()));
        let mut shield = ItemStack::new("minecraft:shield", 1);
        shield.damage = 12;
        let mut mob = Mob::new(31, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        mob.extra.set_slot_stack(MAINHAND, Some(sword.clone()));
        mob.extra.set_slot_stack(OFFHAND, Some(shield.clone()));
        game.mobs.push(mob);
        let swap = |game: &mut super::super::Game| {
            game.handle_packet(C::EntityEvent(EntityEvent { id: 31, event: 55 }))
                .unwrap();
        };
        swap(game);
        let m = game.mobs.iter().find(|m| m.id == 31).unwrap();
        assert_eq!(m.extra.slot_stack(MAINHAND), Some(&shield));
        assert_eq!(m.extra.slot_stack(OFFHAND), Some(&sword));
        swap(game);
        let m = game.mobs.iter().find(|m| m.id == 31).unwrap();
        assert_eq!(m.extra.slot_stack(MAINHAND), Some(&sword));
        assert_eq!(m.extra.slot_stack(OFFHAND), Some(&shield));
    });
}

#[test]
fn client_menu_generation_changes_on_reused_window_ids() {
    let mut menu = super::ClientMenu::default();
    let inventory = menu.generation;
    menu.set(Some((7, "minecraft:generic_9x3".to_owned())));
    let first = menu.generation;
    assert_ne!(inventory, first);
    menu.set(None);
    let closed = menu.generation;
    assert_ne!(first, closed);
    assert!(menu.as_ref().is_none());
    menu.set(Some((7, "minecraft:generic_9x3".to_owned())));
    assert_ne!(closed, menu.generation);
    assert_ne!(first, menu.generation);
    assert_eq!(menu.as_ref().map(|entry| entry.0), Some(7));
    let before_replacement = menu.generation;
    menu.set(Some((7, "minecraft:generic_9x3".to_owned())));
    assert_ne!(before_replacement, menu.generation);
}

#[test]
fn client_menu_slot_mapping_covers_inventory_and_containers() {
    for (name, count, first, last) in [
        ("inventory", 46, 200, 564),
        ("minecraft:crafting", 46, 200, 8),
        ("minecraft:generic_9x3", 63, 300, 8),
        ("minecraft:hopper", 41, 300, 8),
        ("minecraft:furnace", 39, 300, 8),
        ("minecraft:brewing_stand", 41, 300, 8),
    ] {
        assert_eq!(super::Game::inventory_screen_slot(name, 0), Some(first));
        assert_eq!(
            super::Game::inventory_screen_slot(name, count - 1),
            Some(last)
        );
        assert_eq!(super::Game::inventory_screen_slot(name, count), None);
    }
    assert_eq!(
        super::Game::inventory_screen_slot("minecraft:unknown", 0),
        None
    );
    // A remote mount menu: the saddle and body slots, then the packet's
    // columns by three rows of chest, then the inventory and the hotbar.
    // Nine columns run past the five a vanilla mount carries.
    let mount9 = "horizon:mount9";
    assert_eq!(super::Game::inventory_screen_slot(mount9, 0), Some(700));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 1), Some(701));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 2), Some(710));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 28), Some(736));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 29), Some(9));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 55), Some(35));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 56), Some(0));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 64), Some(8));
    assert_eq!(super::Game::inventory_screen_slot(mount9, 65), None);
    // No columns: the inventory follows the two equip slots directly.
    assert_eq!(
        super::Game::inventory_screen_slot("horizon:mount0", 2),
        Some(9)
    );
}

#[test]
#[ignore = "daily"]
fn transactional_bucket_hands_reach_the_owning_client() {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::lan::{Out, PlayerSender};
    use horizon_protocol::buf::Reader;
    use mod_api::{HostTransaction, ITEM_FLUIDS, ItemPlace, ServerHost, move_resources};

    with_guests(|server| {
        let (tx, rx) = std::sync::mpsc::channel();
        server.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.sender = PlayerSender::new(tx, Arc::default());
            guest.selected = 2;
            guest.inventory[2] = Some(ItemStack::new("minecraft:bucket", 1));
            guest.offhand = Some(ItemStack::new("minecraft:water_bucket", 1));
        });
        let main = ItemPlace::PlayerHand {
            player: 12,
            hand: horizon_client::first_person::Hand::Main,
        };
        let off = ItemPlace::PlayerHand {
            player: 12,
            hand: horizon_client::first_person::Hand::Off,
        };
        with_client_game(|client| {
            let (_reader, _writer) = connect_menu_test(client);
            spawn_menu_test(client);
            client.selected = 2;
            // Consume actual server packets through the client's ordinary handler.
            let deliver = |client: &mut Game<'_>| {
                let mut slots = Vec::new();
                for out in rx.try_iter() {
                    let bodies = match out {
                        Out::Packet(body) => vec![body],
                        Out::Packets(bodies) => bodies,
                        Out::Disconnect(_) => panic!("owner disconnected"),
                    };
                    for body in bodies {
                        let mut reader = Reader::new(&body);
                        let id = reader.varint().unwrap();
                        let packet = C::decode(id, reader.rest()).unwrap();
                        // Other tick packets concern entity/chunk state, not this contract.
                        if let C::ContainerSetSlot(ref slot) = packet {
                            slots.push(slot.slot);
                            client.handle_packet(packet).unwrap();
                        }
                    }
                }
                slots
            };
            server.tick_lan(true);
            deliver(client);
            assert_eq!(
                client.inventory[2],
                Some(ItemStack::new("minecraft:bucket", 1))
            );
            assert_eq!(
                client.offhand,
                Some(ItemStack::new("minecraft:water_bucket", 1))
            );

            for commit in [false, true] {
                let host: &mut dyn ServerHost = server;
                let result = host.transaction(|host, tx| {
                    let source = off.capability(host, &ITEM_FLUIDS).unwrap();
                    let target = main.capability(host, &ITEM_FLUIDS).unwrap();
                    assert_eq!(
                        move_resources(host, &source, &target, |_| true, 1000, tx).unwrap(),
                        1000
                    );
                    if commit { Ok(()) } else { Err(()) }
                });
                assert_eq!(result.is_ok(), commit);
                server.tick_lan(true);
                let slots = deliver(client);
                if commit {
                    assert!(slots.contains(&38), "selected hotbar slot published");
                    assert!(slots.contains(&45), "offhand published");
                } else {
                    assert!(slots.is_empty(), "abort publishes no tentative inventory");
                }
                let (held, other) = if commit {
                    ("minecraft:water_bucket", "minecraft:bucket")
                } else {
                    ("minecraft:bucket", "minecraft:water_bucket")
                };
                assert_eq!(
                    client.inventory[client.selected],
                    Some(ItemStack::new(held, 1))
                );
                assert_eq!(client.offhand, Some(ItemStack::new(other, 1)));
                let guest = &server.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(guest.inventory[2], client.inventory[2]);
                assert_eq!(guest.offhand, client.offhand);
            }
            server.tick_lan(true);
            assert!(
                deliver(client).is_empty(),
                "settled slots are not sent twice"
            );
        });
    });
}

/// A client connecting through a local pipe and through configuration, as
/// the client menu tests drive it: the server end's reader (what the
/// client sends) and writer.
pub(crate) fn connect_menu_test(
    game: &mut super::Game<'_>,
) -> (
    horizon_protocol::connection::ConnReader,
    horizon_protocol::connection::ConnWriter,
) {
    use horizon_protocol::{
        connection::Connection,
        packets::{Empty, configuration as cfg, login},
    };
    game.options.execution_role = ExecutionRole::Client;
    let (client, server) = Pipe::pair();
    game.connect_local(client, "MenuReadTest").unwrap();
    let (mut reader, mut writer) = Connection::local(server).split();
    reader
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    reader.recv().unwrap();
    reader.recv().unwrap();
    writer
        .send(
            &login::Clientbound::LoginFinished(login::LoginFinished {
                profile: login::GameProfile {
                    uuid: 42,
                    name: "MenuReadTest".into(),
                    properties: vec![],
                },
                session: 1,
                options: 0,
            })
            .encode(),
        )
        .unwrap();
    let (id, body) = reader.recv().unwrap();
    assert!(matches!(
        login::Serverbound::decode(id, &body).unwrap(),
        login::Serverbound::LoginAcknowledged(_)
    ));
    reader.recv().unwrap(); // Brand.
    reader.recv().unwrap(); // Mod list.
    reader.recv().unwrap(); // Client information.
    writer
        .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
        .unwrap();
    let (id, body) = reader.recv().unwrap();
    assert!(matches!(
        cfg::Serverbound::decode(id, &body).unwrap(),
        cfg::Serverbound::FinishConfiguration(_)
    ));
    (reader, writer)
}

#[test]
#[ignore = "daily"]
fn dimension_transition_screen_is_selected_at_entry_drawn_and_dropped() {
    use horizon_client::hud::HudBatch;
    use mod_api::__private::game::RegistrationContextNew;
    use mod_api::{DimensionTransition, DimensionTransitionScreen};

    struct Arrival;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Arrival {
        fn register_dimension_transition_screen(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterDimensionTransitionScreenEvent<'_>,
        ) {
            event.screens.push(DimensionTransitionScreen {
                screen: "transition_test:arrival".into(),
                transition: DimensionTransition::Conditional {
                    to: "transition_test:b".into(),
                    from: "transition_test:a".into(),
                },
            });
        }
        fn dimension_transition_screen_draw(
            &self,
            _: &dyn mod_api::ClientHost,
            event: &mut mod_api::DimensionTransitionScreenDrawEvent<'_>,
        ) {
            assert_eq!(event.screen, "transition_test:arrival");
            assert_eq!(event.reason, mod_api::DimensionTransitionReason::Other);
            assert_eq!(event.progress, Some(0.25));
            event.draw.fill([0.0, 0.0, 80.0, 10.0], 0xFF102030);
        }
    }
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("transition_test", Box::new(Arrival))].into(),
        || {
            let mut registrations = Vec::new();
            Game::native_register_dimension_transition_screen(
                &mod_api::RegistrationContext::new(),
                &mut registrations,
            );
            horizon_client_render::dimension_transition::register(registrations);
            with_game(|game| {
                game.options.execution_role = ExecutionRole::Client;
                let (client, _server) = Pipe::pair();
                game.connect_local(client, "TransitionTest").unwrap();
                let mut spawn = horizon_protocol::packets::play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "transition_test:a".into(),
                    game_type: 0,
                    previous_game_type: None,
                    flat: true,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                };
                game.enter_remote_dimension(&spawn, false, Reason::Other);
                assert_eq!(
                    game.remote.as_ref().unwrap().level_load.transition_screen(),
                    None
                );
                spawn.dimension = "transition_test:b".into();
                game.enter_remote_dimension(&spawn, true, Reason::Other);
                let tracker = game.remote.as_ref().unwrap().level_load;
                assert!(tracker.transition_screen().is_some());
                let mut batch = HudBatch::scratch([320, 240]);
                assert!(game.draw_dimension_transition_screen(&mut batch, &tracker, Some(0.25)));
                assert!(!batch.vertices.is_empty());
                game.remote.as_mut().unwrap().level_load.finish();
                let tracker = game.remote.as_ref().unwrap().level_load;
                assert!(!game.draw_dimension_transition_screen(&mut batch, &tracker, None));
                spawn.dimension = "transition_test:c".into();
                game.enter_remote_dimension(&spawn, true, Reason::Other);
                let tracker = game.remote.as_ref().unwrap().level_load;
                let mut vanilla = HudBatch::scratch([320, 240]);
                assert!(!game.draw_dimension_transition_screen(&mut vanilla, &tracker, None));
                game.draw_level_loading_background(&mut vanilla, tracker.reason);
                assert!(!vanilla.vertices.is_empty());
            });
        },
    );
}

fn overworld_spawn(game_type: i32, flat: bool) -> SpawnInfo {
    SpawnInfo {
        dimension_type: 0,
        dimension: "minecraft:overworld".into(),
        game_type,
        previous_game_type: None,
        flat,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

fn spawn_spectator(game: &mut super::Game<'_>) -> SpawnInfo {
    let spawn = overworld_spawn(3, true);
    game.enter_remote_dimension(&spawn, false, Reason::Other);
    let remote = game.remote.as_mut().unwrap();
    remote.logged_in = true;
    remote.entity_id = 7;
    spawn
}

/// Spawns the connected client in the overworld as entity 7, profile 42.
pub(crate) fn spawn_menu_test(
    game: &mut super::Game<'_>,
) -> horizon_protocol::packets::play::SpawnInfo {
    let spawn = overworld_spawn(0, true);
    game.enter_remote_dimension(&spawn, false, Reason::Other);
    let remote = game.remote.as_mut().unwrap();
    remote.logged_in = true;
    remote.entity_id = 7;
    remote.profile = 42;
    spawn
}

/// A player killed while away joins dead (#19556): the server sends its
/// health, never the death packet (`handlePlayerCombatKill`). Once the level
/// loading screen has closed, `Gui.tick` shows the death screen, or asks for
/// the respawn when the server hides it, and the dead player doesn't fall.
#[test]
#[ignore = "daily"]
fn a_player_who_joins_dead_gets_the_death_screen_or_asks_to_respawn() {
    use horizon_protocol::packets::play::Serverbound as S;

    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        // Its health can come before its new player (a level change on the way in).
        game.handle_packet(C::SetHealth(play::SetHealth {
            health: 0.0,
            food: 20,
            saturation: 5.0,
        }))
        .unwrap();
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [8.5, 70.0, 8.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        assert_eq!(game.player.as_ref().unwrap().health.health(), 0.0);
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        let remote = game.remote.as_mut().unwrap();
        remote.level_load.finish();
        remote.loaded_sent = true;
        game.tick_remote_player(true, false).unwrap();
        assert_eq!(game.screen, Screen::Dead);

        // The server hides the death screen (`immediate_respawn`): the respawn
        // is asked for instead, and the dead player stays in the air meanwhile.
        game.handle_packet(C::GameEvent(play::GameEvent {
            event: 11,
            param: 1.0,
        }))
        .unwrap();
        game.screen = Screen::Playing;
        game.tick_remote_player(true, false).unwrap();
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(game.player.as_ref().unwrap().position.y, 70.0);
        reader
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        let respawns = std::iter::from_fn(|| reader.recv().ok())
            .filter(|(id, body)| {
                matches!(
                    S::decode(*id, body),
                    Ok(S::ClientCommand(play::ClientCommand { action: 0 }))
                )
            })
            .count();
        // One for the hidden screen; the death screen asked for none.
        assert_eq!(respawns, 1);

        // Nor is it driven by a vehicle it was riding.
        let boat = Vec3::new(9.5, 70.0, 8.5);
        game.boats
            .push(crate::game::boats::Boat::new(9, "oak".into(), boat, 0.0));
        game.riding = Some(9);
        game.keys.insert(super::super::KeyCode::KeyW);
        game.tick_remote_player(true, false).unwrap();
        let at = game.player.as_ref().unwrap().position;
        assert_eq!((at.x, at.y, at.z), (8.5, 70.0, 8.5));
        assert_eq!(game.boats[0].position.z, 8.5);
    });
}

/// A right-click with an empty hand on the inventory's crafting result goes to the server
/// as a click on menu slot 0, whether the result is empty or a stack that could split.
#[test]
#[ignore = "daily"]
fn an_empty_hand_right_click_on_the_crafting_result_is_sent() {
    use horizon_client::menu::Input;

    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        game.set_screen(Screen::Inventory);
        for result in [None, Some(ItemStack::new("minecraft:oak_planks", 4))] {
            let row = format!("{result:?}");
            game.carried = None;
            game.remote.as_mut().unwrap().craft_result = result;
            assert!(
                game.remote_menu_ops(&[(Some(200), 1, Input::Pickup)]),
                "{row}"
            );
            let sent = (0..32)
                .find_map(|_| {
                    let (id, body) = reader.recv().unwrap_or_else(|e| panic!("{row}: {e:?}"));
                    match play::Serverbound::decode(id, &body)
                        .unwrap_or_else(|e| panic!("{row}: {e:?}"))
                    {
                        play::Serverbound::ContainerClick(sent) => Some(sent),
                        _ => None,
                    }
                })
                .unwrap_or_else(|| panic!("{row}: no click sent"));
            assert_eq!(
                (sent.container, sent.slot, sent.button, sent.input),
                (0, 0, 1, 0),
                "{row}"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn stock_click_predictions_match_loopback_packets_with_or_without_listener() {
    use horizon_client::menu::Input;
    use horizon_protocol::{item::Stack, packets::play::Serverbound as S};
    use mod_api::{
        ClientHost, ContainerClickSentEvent, ContainerClickSnapshot, Hooks, ModEntry,
        PredictedClickStack,
    };
    use mod_platform::testing::with_mods;
    use std::sync::Mutex;

    struct Observe(Arc<Mutex<Vec<ContainerClickSnapshot>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Observe {
        fn container_click_sent(
            &self,
            _: &dyn ClientHost,
            event: &mut ContainerClickSentEvent<'_>,
        ) {
            self.0.lock().unwrap().push(event.click.clone());
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let drive = |mods| {
        let mut received = Vec::new();
        let mut expected_observation = Vec::new();
        with_mods(mods, || {
            with_client_game(|game| {
                let (mut reader, _writer) = connect_menu_test(game);
                spawn_menu_test(game);
                // The stock player inventory is a real menu, even though the
                // server did not open a window or send a title.
                game.screen = super::Screen::Inventory;
                assert_eq!(game.remote_menu().0, 0);
                let stone = game.item_id("minecraft:stone");
                let dirt = game.item_id("minecraft:dirt");
                assert_ne!(stone, dirt);
                game.handle_packet(C::SetPlayerInventory(play::SetPlayerInventory {
                    slot: 0,
                    item: Some(Stack::new(stone, 5)),
                }))
                .unwrap();
                game.handle_packet(C::SetCursorItem(play::SetCursorItem {
                    item: Some(Stack::new(dirt, 3)),
                }))
                .unwrap();
                game.remote.as_mut().unwrap().inventory_state_id = 17;

                assert!(!game.click_open_inventory(Some(999), 0, Input::Pickup));
                assert!(game.click_open_inventory(Some(0), 0, Input::Pickup));
                game.throw_click(true, Input::Pickup);
                game.throw_click(false, Input::Throw);
                game.throw_click(false, Input::Pickup);
                assert!(game.click_open_inventory(Some(0), 0, Input::Pickup));

                let chest = game
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:menu")
                    .unwrap()
                    .id("minecraft:generic_9x3")
                    .unwrap();
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container: 7,
                    menu: chest,
                    title: Tag::String("Chest".into()),
                }))
                .unwrap();
                game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 7,
                    state: 23,
                    slot: 2,
                    item: Some(Stack::new(stone, 6)),
                }))
                .unwrap();
                game.handle_packet(C::SetCursorItem(play::SetCursorItem { item: None }))
                    .unwrap();
                assert!(game.click_open_inventory(Some(302), 1, Input::Pickup));

                let resolve = |item, count| {
                    let name = match item {
                        id if id == stone => "minecraft:stone",
                        id if id == dirt => "minecraft:dirt",
                        _ => panic!("unexpected item id {item}"),
                    };
                    PredictedClickStack::new(Some(name.into()), count)
                };
                let stone = |count| resolve(stone, count);
                let dirt = |count| resolve(dirt, count);
                let expected = [
                    ContainerClickSnapshot::new(
                        0,
                        17,
                        36,
                        0,
                        0,
                        vec![(36, Some(dirt(3)))],
                        Some(stone(5)),
                    ),
                    ContainerClickSnapshot::new(0, 17, -999, 1, 0, vec![], Some(stone(4))),
                    ContainerClickSnapshot::new(0, 17, -999, 0, 4, vec![], Some(stone(4))),
                    ContainerClickSnapshot::new(0, 17, -999, 0, 0, vec![], None),
                    ContainerClickSnapshot::new(0, 17, 36, 0, 0, vec![(36, None)], Some(dirt(3))),
                    ContainerClickSnapshot::new(
                        7,
                        23,
                        2,
                        1,
                        0,
                        vec![(2, Some(stone(3)))],
                        Some(stone(3)),
                    ),
                ];
                for predicted in &expected {
                    let (frame, sent) = (0..32)
                        .find_map(|_| {
                            let (id, body) = reader.recv().unwrap();
                            match S::decode(id, &body).unwrap() {
                                S::ContainerClick(click) => Some(((id, body), click)),
                                _ => None,
                            }
                        })
                        .expect("stock click never reached the loopback");
                    let resolve_stack =
                        |stack: horizon_protocol::item::Hashed| resolve(stack.item, stack.count);
                    let prediction = ContainerClickSnapshot::new(
                        sent.container,
                        sent.state,
                        sent.slot,
                        sent.button,
                        sent.input,
                        sent.changed
                            .into_iter()
                            .map(|(slot, stack)| (slot, stack.map(resolve_stack)))
                            .collect(),
                        sent.carried.map(resolve_stack),
                    );
                    assert_eq!(&prediction, predicted);
                    expected_observation.push(prediction);
                    received.push(frame);
                }
                reader
                    .set_read_timeout(Some(std::time::Duration::from_millis(20)))
                    .unwrap();
                assert!(reader.recv().unwrap_err().is_timed_out());
            });
        });
        (received, expected_observation)
    };
    let (baseline, _) = drive(Vec::new().into());
    assert!(seen.lock().unwrap().is_empty());
    let (observed, expected_observation) = drive(
        vec![ModEntry::new(
            "click_test",
            Box::new(Observe(Arc::clone(&seen))),
        )]
        .into(),
    );
    assert_eq!(observed, baseline);
    assert_eq!(*seen.lock().unwrap(), expected_observation);
}

#[test]
#[ignore = "daily"]
fn client_menu_reads_follow_packets_and_lifetimes() {
    use horizon_protocol::item::Stack;

    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        assert!(
            game.local_player()
                .and_then(|player| game.player_container_menu(player))
                .is_none()
        );
        let spawn = spawn_menu_test(game);
        let menu = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_eq!(game.menu_slot_count(menu), Some(46));
        assert_eq!(game.menu_slot(menu, 46), None);
        assert_eq!(game.menu_slot(menu, 36), Some(None));
        let stone = Some(Stack::new(game.item_id("minecraft:stone"), 3));
        game.handle_packet(C::SetPlayerInventory(play::SetPlayerInventory {
            slot: 0,
            item: stone.clone(),
        }))
        .unwrap();
        assert_eq!(game.menu_slot(menu, 36).unwrap().unwrap().count, 3);
        use mod_api::{DragKind, MenuClick, MouseButton, SwapWith};
        let pickup = |slot| MenuClick::Pickup {
            slot: Some(slot),
            button: MouseButton::Left,
        };
        for invalid in [
            pickup(46),
            pickup(usize::MAX),
            MenuClick::Swap {
                slot: 36,
                with: SwapWith::Hotbar(9),
            },
            MenuClick::Clone { slot: 36 },
            MenuClick::Drag {
                kind: DragKind::Clone,
                slots: vec![36],
            },
            MenuClick::Drag {
                kind: DragKind::Split,
                slots: vec![36, usize::MAX],
            },
        ] {
            assert!(!menu.click(game, &[invalid]));
            assert_eq!(menu.slot(game, 36).unwrap().unwrap().count(), 3);
            assert_eq!(menu.carried(game), Some(None));
        }
        game.options.execution_role = ExecutionRole::IntegratedServer;
        assert!(!menu.click(game, &[pickup(36)]));
        game.options.execution_role = ExecutionRole::Client;
        let screen = game.screen;
        game.screen = Screen::Creative;
        assert!(!menu.click(game, &[pickup(36)]));
        game.screen = screen;
        game.remote.as_mut().unwrap().inventory_state_id = 17;
        assert!(menu.click(game, &[pickup(36)]));
        let (id, body) = reader.recv().unwrap();
        let play::Serverbound::ContainerClick(sent) = play::Serverbound::decode(id, &body).unwrap()
        else {
            panic!("expected the first valid click, not a refused request");
        };
        assert_eq!(
            (
                sent.container,
                sent.state,
                sent.slot,
                sent.button,
                sent.input
            ),
            (0, 17, 36, 0, 0)
        );
        assert_eq!(sent.changed.len(), 1);
        assert_eq!(sent.changed[0].0, 36);
        assert!(sent.changed[0].1.is_none());
        assert_eq!(sent.carried.unwrap().count, 3);
        assert_eq!(menu.slot(game, 36), Some(None));
        assert_eq!(menu.carried(game).unwrap().unwrap().count(), 3);
        assert!(!menu.click(game, &[pickup(36), pickup(usize::MAX),]));
        assert_eq!(menu.slot(game, 36), Some(None));
        assert_eq!(menu.carried(game).unwrap().unwrap().count(), 3);
        assert!(menu.click(
            game,
            &[MenuClick::Drag {
                kind: DragKind::Split,
                slots: vec![37]
            },]
        ));
        assert_eq!(menu.slot(game, 37).unwrap().unwrap().count(), 3);
        assert_eq!(menu.carried(game), Some(None));
        assert!(menu.click(game, &[pickup(37)]));
        assert!(menu.click(game, &[pickup(36)]));
        assert_eq!(menu.carried(game), Some(None));
        assert_eq!(menu.slot(game, 36).unwrap().unwrap().count(), 3);
        game.handle_packet(C::SetPlayerInventory(play::SetPlayerInventory {
            slot: 0,
            item: Some(Stack::new(game.item_id("minecraft:stone"), 2)),
        }))
        .unwrap();
        assert_eq!(menu.slot(game, 36).unwrap().unwrap().count(), 2);
        assert!(menu.click(game, &[MenuClick::QuickMove { slot: 36 }]));
        assert_eq!(menu.slot(game, 36), Some(None));
        assert_eq!(menu.slot(game, 9).unwrap().unwrap().count(), 2);
        assert!(menu.click(
            game,
            &[MenuClick::Swap {
                slot: 9,
                with: SwapWith::Hotbar(1)
            }]
        ));
        assert_eq!(menu.slot(game, 9), Some(None));
        assert_eq!(menu.slot(game, 37).unwrap().unwrap().count(), 2);
        assert!(menu.click(
            game,
            &[MenuClick::Throw {
                slot: 37,
                whole_stack: true
            }]
        ));
        assert_eq!(menu.slot(game, 37), Some(None));
        game.handle_packet(C::SetCursorItem(play::SetCursorItem {
            item: stone.clone(),
        }))
        .unwrap();
        assert_eq!(game.menu_carried(menu).unwrap().unwrap().count, 3);
        let crafting_id = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:crafting")
            .unwrap();
        let open = || {
            C::OpenScreen(play::OpenScreen {
                container: 7,
                menu: crafting_id,
                title: Tag::String("Crafting".into()),
            })
        };
        game.handle_packet(open()).unwrap();
        assert_eq!(game.menu_slot_count(menu), None);
        assert!(!menu.click(game, &[pickup(36)]));
        let crafting = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_eq!(game.menu_slot_count(crafting), Some(46));
        game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
            container: 7,
            state: 0,
            slot: 1,
            item: stone.clone(),
        }))
        .unwrap();
        assert_eq!(game.menu_slot(crafting, 1).unwrap().unwrap().count, 3);
        game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
            container: 7,
            state: 0,
            slot: 0,
            item: stone,
        }))
        .unwrap();
        assert_eq!(game.menu_slot(crafting, 0).unwrap().unwrap().count, 3);
        game.handle_packet(open()).unwrap();
        assert_eq!(game.menu_slot_count(crafting), None);
        assert!(!crafting.click(game, &[pickup(1)]));
        let crafting = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn.clone(),
            keep: 0,
        }))
        .unwrap();
        assert_eq!(game.menu_slot_count(crafting), None);
        assert!(!crafting.click(game, &[pickup(1)]));
        let inventory = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_ne!(inventory, menu);
        let chest_id = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:generic_9x3")
            .unwrap();
        game.handle_packet(C::OpenScreen(play::OpenScreen {
            container: 7,
            menu: chest_id,
            title: Tag::String("Chest".into()),
        }))
        .unwrap();
        let chest = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_eq!(game.menu_slot_count(chest), Some(63));
        let stone = Some(Stack::new(game.item_id("minecraft:stone"), 4));
        game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
            container: 7,
            state: 0,
            slot: 2,
            item: stone,
        }))
        .unwrap();
        assert_eq!(game.menu_slot(chest, 2).unwrap().unwrap().count, 4);
        assert_eq!(game.menu_slot(chest, 3), Some(None));
        game.handle_packet(C::SetCursorItem(play::SetCursorItem { item: None }))
            .unwrap();
        assert!(chest.click(game, &[pickup(2)]));
        assert_eq!(chest.slot(game, 2), Some(None));
        assert_eq!(chest.carried(game).unwrap().unwrap().count(), 4);
        assert!(chest.click(game, &[pickup(2)]));
        assert_eq!(chest.slot(game, 2).unwrap().unwrap().count(), 4);
        assert_eq!(chest.carried(game), Some(None));
        for expected in [
            (0, 17, -999, 0, 5),
            (0, 17, 37, 1, 5),
            (0, 17, -999, 2, 5),
            (0, 17, 37, 0, 0),
            (0, 17, 36, 0, 0),
            (0, 17, 36, 0, 1),
            (0, 17, 9, 1, 2),
            (0, 17, 37, 1, 4),
            (7, 0, 2, 0, 0),
            (7, 0, 2, 0, 0),
        ] {
            let sent = (0..32)
                .find_map(|_| {
                    let (id, body) = reader.recv().unwrap();
                    match play::Serverbound::decode(id, &body).unwrap() {
                        play::Serverbound::ContainerClick(sent) => Some(sent),
                        _ => None,
                    }
                })
                .expect("expected click packet");
            assert_eq!(
                (
                    sent.container,
                    sent.state,
                    sent.slot,
                    sent.button,
                    sent.input
                ),
                expected
            );
            if expected == (0, 17, -999, 2, 5) {
                assert!(sent.carried.is_none());
                assert_eq!(sent.changed.len(), 1);
                assert_eq!(sent.changed[0].0, 37);
                assert_eq!(sent.changed[0].1.as_ref().unwrap().count, 3);
            }
        }
        reader
            .set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .unwrap();
        assert!(reader.recv().unwrap_err().is_timed_out());
        game.remote
            .as_mut()
            .unwrap()
            .menu
            .set(Some((7, "minecraft:unknown".into())));
        assert!(
            game.local_player()
                .and_then(|player| game.player_container_menu(player))
                .is_none()
        );
        assert_eq!(game.menu_slot_count(inventory), None);
        assert_eq!(game.menu_slot_count(chest), None);
        game.remote.as_mut().unwrap().menu.set(None);
        let before_replacement = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        let mut other = spawn;
        other.dimension = "test:other_overworld".into();
        game.enter_remote_dimension(&other, true, Reason::Other);
        assert_eq!(game.menu_slot_count(before_replacement), None);
        assert!(!before_replacement.click(game, &[pickup(36)]));
        let before_logout = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        game.client_logging_out();
        assert_eq!(game.menu_slot_count(before_logout), None);
        assert!(!before_logout.click(game, &[pickup(36)]));
        assert!(
            game.local_player()
                .and_then(|player| game.player_container_menu(player))
                .is_none()
        );
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "MenuReadTest").unwrap();
        game.enter_remote_dimension(&other, false, Reason::Other);
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        let reconnected = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_eq!(game.menu_slot_count(before_logout), None);
        assert_eq!(game.menu_slot_count(reconnected), Some(46));
        assert_ne!(reconnected, before_logout);
    });
}

/// `MenuRef::close` and `click_button` go through the screen's own close
/// and the button packet, and refuse a menu that is not open or stale.
#[test]
#[ignore = "daily"]
fn client_menu_close_and_button_click_reach_the_server() {
    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        let sent = |reader: &mut horizon_protocol::connection::ConnReader| {
            (0..32).find_map(|_| {
                let (id, body) = reader.recv().ok()?;
                match play::Serverbound::decode(id, &body).unwrap() {
                    p @ (play::Serverbound::ContainerClose(_)
                    | play::Serverbound::ContainerButtonClick(_)) => Some(p),
                    _ => None,
                }
            })
        };
        // The inventory menu while playing: no screen to close, no buttons.
        let inventory = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_eq!(game.screen, Screen::Playing);
        assert!(!inventory.close(game));
        assert!(!inventory.click_button(game, 0));
        let loom = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:loom")
            .unwrap();
        let open = |game: &mut Game<'_>| {
            game.handle_packet(C::OpenScreen(play::OpenScreen {
                container: 5,
                menu: loom,
                title: Tag::String("Loom".into()),
            }))
            .unwrap();
            game.local_player()
                .and_then(|player| game.player_container_menu(player))
                .unwrap()
        };
        let menu = open(game);
        assert_eq!(game.screen, Screen::Inventory);
        // The old inventory handle is stale now that the loom replaced it.
        assert!(!inventory.close(game));
        assert!(!inventory.click_button(game, 0));
        game.options.execution_role = ExecutionRole::IntegratedServer;
        assert!(!menu.click_button(game, 3));
        assert!(!menu.close(game));
        game.options.execution_role = ExecutionRole::Client;
        assert_eq!(game.screen, Screen::Inventory);
        assert!(menu.click_button(game, 3));
        let Some(play::Serverbound::ContainerButtonClick(click)) = sent(&mut reader) else {
            panic!("expected the button click, not a refused request");
        };
        assert_eq!((click.container, click.button), (5, 3));
        assert!(menu.close(game));
        assert_eq!(game.screen, Screen::Playing);
        let Some(play::Serverbound::ContainerClose(close)) = sent(&mut reader) else {
            panic!("expected the close");
        };
        assert_eq!(close.container, 5);
        assert!(game.remote.as_ref().unwrap().menu.as_ref().is_none());
        // Closed: the handle is stale and nothing more is sent.
        assert!(!menu.close(game));
        assert!(!menu.click_button(game, 3));
        // A server-side close leaves a reopened menu's old handle stale too.
        let first = open(game);
        game.handle_packet(C::ContainerClose(play::ContainerClose { container: 5 }))
            .unwrap();
        let second = open(game);
        assert!(!first.close(game));
        assert!(!first.click_button(game, 3));
        assert!(second.close(game));
        reader
            .set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .unwrap();
        let Some(play::Serverbound::ContainerClose(close)) = sent(&mut reader) else {
            panic!("expected the second close");
        };
        assert_eq!(close.container, 5);
        assert!(sent(&mut reader).is_none());
    });
}

/// `MenuRef::destroy_carried` clears only the creative screen's locally owned
/// carried cursor stack and drag state without sending packets, refusing
/// non-creative, server-owned, non-client and stale menus with `None`.
#[test]
#[ignore = "daily"]
fn client_menu_destroy_carried_only_clears_creative_cursor() {
    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        reader
            .set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .unwrap();
        let drain_packets = |reader: &mut horizon_protocol::connection::ConnReader| {
            let mut count = 0usize;
            while reader.recv().is_ok() {
                count += 1;
            }
            count
        };
        let _ = drain_packets(&mut reader);

        let inventory = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();

        // Non-creative screens (Playing and survival Inventory) refuse without touching carried.
        game.carried = Some(ItemStack::new("minecraft:stone", 16));
        assert_eq!(game.screen, Screen::Playing);
        assert_eq!(inventory.destroy_carried(game), None);
        assert_eq!(game.carried.as_ref().map(|s| s.count), Some(16));

        game.screen = Screen::Inventory;
        assert_eq!(inventory.destroy_carried(game), None);
        assert_eq!(game.carried.as_ref().map(|s| s.count), Some(16));

        // Creative inventory screen: destroys local carried stack and resets drag state, no packets.
        game.screen = Screen::Creative;
        game.inv_drag = Some((0, vec![0]));
        assert_eq!(inventory.destroy_carried(game), Some(true));
        assert_eq!(inventory.carried(game), Some(None));
        assert!(game.carried.is_none());
        assert!(game.inv_drag.is_none());
        assert_eq!(drain_packets(&mut reader), 0);

        // Calling again when cursor is already empty returns Some(false) and sends nothing.
        assert_eq!(inventory.destroy_carried(game), Some(false));
        assert!(game.carried.is_none());
        assert_eq!(drain_packets(&mut reader), 0);

        // Non-client execution role refuses even while on the creative screen.
        game.carried = Some(ItemStack::new("minecraft:dirt", 4));
        game.options.execution_role = ExecutionRole::IntegratedServer;
        assert_eq!(inventory.destroy_carried(game), None);
        assert_eq!(game.carried.as_ref().map(|s| s.count), Some(4));
        game.options.execution_role = ExecutionRole::Client;

        // Server-owned container menu (and stale inventory handle) both refuse with None.
        let loom = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:loom")
            .unwrap();
        game.handle_packet(C::OpenScreen(play::OpenScreen {
            container: 5,
            menu: loom,
            title: Tag::String("Loom".into()),
        }))
        .unwrap();
        let menu = game
            .local_player()
            .and_then(|player| game.player_container_menu(player))
            .unwrap();
        assert_eq!(game.screen, Screen::Inventory);
        game.carried = Some(ItemStack::new("minecraft:diamond", 2));
        assert_eq!(menu.destroy_carried(game), None);
        assert_eq!(inventory.destroy_carried(game), None);
        assert_eq!(game.carried.as_ref().map(|s| s.count), Some(2));
        assert_eq!(drain_packets(&mut reader), 0);
    });
}

/// A mod's `client_sign_submit` decides what a server is sent when the sign editor closes.
#[test]
#[ignore = "daily"]
fn a_mod_decides_what_a_server_is_sent_from_the_sign_editor() {
    use crate::game::native_hooks::with_sign_submit_listener as with_listener;
    use horizon_client::signs::SignData;
    use horizon_protocol::packets::play::Serverbound as S;

    with_listener(|heard| {
        with_game(|game| {
            let (mut reader, _writer) = connect_menu_test(game);
            spawn_menu_test(game);
            reader
                .set_read_timeout(Some(std::time::Duration::from_millis(200)))
                .unwrap();
            let pos = (0, 65, 0);
            let mut submit = |game: &mut Game<'_>| {
                game.world
                    .block_entities
                    .insert(pos, BlockEntity::Sign(SignData::default()));
                game.remote_open_sign_editor(play::OpenSignEditor {
                    pos: [pos.0, pos.1, pos.2],
                    front: false,
                });
                game.sign_input(None, Some("typed"));
                game.close_sign_editor();
                let mut sent = Vec::new();
                while let Ok((id, body)) = reader.recv() {
                    if let Ok(S::SignUpdate(update)) = S::decode(id, &body) {
                        sent.push((update.front, update.lines));
                    }
                }
                sent
            };
            let lines = |first: &str| [first.into(), String::new(), String::new(), String::new()];
            assert_eq!(submit(game), [(false, lines("typed"))]);
            heard.lock().unwrap().rewrite = Some(vec!["mine".into()]);
            assert_eq!(submit(game), [(false, lines("mine"))]);
            heard.lock().unwrap().cancel = true;
            assert_eq!(submit(game), []);
            let Some(BlockEntity::Sign(sign)) = game.world.block_entities.get(&pos) else {
                panic!("the sign is gone");
            };
            assert_eq!(sign.back.lines, lines(""));
        });
    });
}

/// `LocalPlayer.clientSideCloseContainer`: a server's container close takes down whatever
/// screen is open (Paper's `closeInventory` sends window 0), each as its `removed` lets it
/// go, and a dead player keeps the death screen.
#[test]
#[ignore = "daily"]
fn a_server_container_close_takes_down_any_screen() {
    use super::super::books::BookScreen;
    use horizon_client::signs::SignData;
    use horizon_protocol::packets::play::Serverbound as S;

    with_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        // The server's position packet makes the player.
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [0.5, 65.0, 0.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        assert!(game.player.is_some());
        reader
            .set_read_timeout(Some(std::time::Duration::from_millis(200)))
            .unwrap();
        let sent = |reader: &mut horizon_protocol::connection::ConnReader| {
            let mut packets = Vec::new();
            while let Ok((id, body)) = reader.recv() {
                packets.extend(S::decode(id, &body).ok());
            }
            packets
        };
        let close = |game: &mut Game<'_>| {
            game.handle_packet(C::ContainerClose(play::ContainerClose { container: 0 }))
                .unwrap();
        };
        sent(&mut reader);
        for screen in [
            Screen::Creative,
            Screen::Paused,
            Screen::Stats,
            Screen::Advancements,
        ] {
            game.set_screen(screen);
            close(game);
            assert_eq!(game.screen, Screen::Playing, "{screen:?} stays open");
        }
        // AdvancementsScreen.removed tells the server the screen closed.
        assert!(sent(&mut reader).iter().any(|p| matches!(
            p,
            S::SeenAdvancements(seen) if seen.action == 1
        )));

        // A book the server opened (`ClientboundOpenBookPacket`).
        game.open_book(BookScreen::View {
            pages: Vec::new(),
            page: 0,
            lectern: None,
        });
        close(game);
        assert!(game.book.is_none());

        // AbstractSignEditScreen.removed sends what was written.
        let pos = (0, 65, 0);
        game.world
            .block_entities
            .insert(pos, BlockEntity::Sign(SignData::default()));
        game.remote_open_sign_editor(play::OpenSignEditor {
            pos: [pos.0, pos.1, pos.2],
            front: true,
        });
        assert!(game.sign_edit.is_some());
        close(game);
        assert!(game.sign_edit.is_none());
        assert!(sent(&mut reader).iter().any(|p| matches!(
            p,
            S::SignUpdate(update) if update.pos == [pos.0, pos.1, pos.2] && update.front
        )));

        // ChatScreen.removed, INTERRUPTED: the typed text stays the draft.
        game.begin_chat_screen("hello", false);
        assert_eq!(game.screen, Screen::Chat);
        close(game);
        assert_eq!(game.screen, Screen::Playing);
        assert!(game.ui.chat_screen.is_none());
        let draft = game.ui.chat_draft.as_ref().map(|d| d.text.as_str());
        assert_eq!(draft, Some("hello"));

        // `setScreen(null)` for a dying player opens a new DeathScreen.
        game.set_screen(Screen::Dead);
        close(game);
        assert_eq!(game.screen, Screen::Dead);
    });
}

#[test]
#[ignore = "daily"]
fn broken_registry_configuration_stops_join_and_reconfiguration() {
    use super::{Dynamic, Event, Received};
    use std::time::Instant;
    with_client_game(|game| {
        let mut broken = Dynamic::default();
        broken.registries.insert(
            "minecraft:timeline".into(),
            vec![(
                "example:day".into(),
                Some(horizon_client::scoreboard::json_to_tag(
                    &serde_json::json!({"clock":"example:absent"}),
                )),
            )],
        );
        let broken = Arc::new(broken);
        for event in [
            Event::Joined {
                registries: broken.clone(),
                uuid: 1,
                name: "Player".into(),
            },
            Event::Reconfigured(2, broken.clone()),
        ] {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "BrokenRegistries").unwrap();
            let previous = game.remote.as_ref().unwrap().registries.clone();
            let why = game.set_registries(broken.clone()).unwrap_err();
            assert!(why.to_string().contains("example:absent"), "{why}");
            let remote = game.remote.as_mut().unwrap();
            assert!(Arc::ptr_eq(&previous, &remote.registries));
            remote
                .backlog
                .push_back((Received::Event(event, None), Instant::now()));
            game.poll_remote_events(crate::game::remote_chunks::Ingress::Tick)
                .unwrap();
            assert!(
                game.remote.is_none(),
                "a refused registry must end the session"
            );
        }
    });
}

/// A client names the level it shows by the server's key, even where `Dim` has
/// no name for it.
#[test]
#[ignore = "daily"]
fn client_handles_reach_a_custom_level() {
    use mod_api::{DimensionKey, LevelRef};

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        use horizon_world::dimension_type::DimensionFacts;
        let _facts_lock = crate::game::world_loading::dimension_facts_test_lock();
        struct ResetLevelFacts;
        impl Drop for ResetLevelFacts {
            fn drop(&mut self) {
                DimensionFacts::set_levels(Vec::new());
            }
        }
        let _reset_facts = ResetLevelFacts;
        let stale_key = horizon_core::LevelKey::parse("test:stale_guest_facts").unwrap();
        let mut stale = DimensionFacts::overworld().clone();
        stale.coordinate_scale = 19.0;
        DimensionFacts::set_levels(vec![(stale_key, stale)]);
        game.connect_local(client, "CustomLevelTest").unwrap();
        assert_eq!(game.dimension_facts_for(stale_key).coordinate_scale, 1.0);
        let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
        let json = serde_json::json!({"min_y": 0, "height": 256,
        "logical_height": 256, "has_skylight": true, "has_ceiling": false,
        "coordinate_scale": 4.0, "ambient_light": 0.3,
        "attributes": {"minecraft:gameplay/fast_lava": true},
        "horizon": {"sky": {
            "hide_sun": true, "hide_moon": true, "hide_sunrise": true
        }}});
        registries.registries.insert(
            "minecraft:dimension_type".into(),
            vec![(
                "test:type".into(),
                Some(horizon_client::scoreboard::json_to_tag(&json)),
            )],
        );
        game.set_registries(Arc::new(registries)).unwrap();
        let spawn = SpawnInfo {
            dimension_type: 0,
            dimension: "test:pocket".into(),
            game_type: 1,
            previous_game_type: None,
            flat: true,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        };
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        game.remote.as_mut().unwrap().logged_in = true;

        let level = game.level("test:pocket").unwrap();
        assert_ne!(level.dimension(), DimensionKey::OVERWORLD);
        assert_eq!(level.dimension().id(game).as_deref(), Some("test:pocket"));
        assert!(game.level("minecraft:overworld").is_none());
        assert!(level.height(game).is_some());
        let facts = level.dimension_type(game).unwrap();
        assert_eq!(facts.id, "test:type");
        assert_eq!(facts.coordinate_scale, 4.0);
        assert_eq!(facts.ambient_light, 0.3);
        assert!(facts.fast_lava);
        assert!(facts.hide_sun && facts.hide_moon && facts.hide_sunrise);
        assert_eq!(game.dimension_type().coordinate_scale, 4.0);
        let overworld = LevelRef::new(level.epoch(), DimensionKey::OVERWORLD);
        assert_eq!(overworld.height(game), None);
        // An equal JSON body with a different type name must not hit the old cache.
        let mut renamed = (*game.remote.as_ref().unwrap().registries).clone();
        renamed
            .registries
            .get_mut("minecraft:dimension_type")
            .unwrap()[0]
            .0 = "test:renamed".into();
        game.set_registries(Arc::new(renamed)).unwrap();
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        assert_eq!(game.dimension_type().id, "test:renamed");
        // Reject invalid server numbers and enums without failing the join.
        for (field, value) in [
            ("coordinate_scale", serde_json::json!(0.0)),
            ("coordinate_scale", serde_json::json!("NaN")),
            ("coordinate_scale", serde_json::Value::Null),
            ("monster_spawn_block_light_limit", serde_json::json!(16)),
            ("monster_spawn_block_light_limit", serde_json::json!(-1)),
            ("skybox", serde_json::json!("invalid")),
        ] {
            let mut invalid = json.clone();
            invalid[field] = value;
            let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
            registries.registries.insert(
                "minecraft:dimension_type".into(),
                vec![(
                    "minecraft:the_nether".into(),
                    Some(horizon_client::scoreboard::json_to_tag(&invalid)),
                )],
            );
            game.set_registries(Arc::new(registries)).unwrap();
            game.enter_remote_dimension(&spawn, false, Reason::Other);
            assert_eq!(game.dimension_type().coordinate_scale, 8.0, "{field}");
            assert!(game.dimension_type().fast_lava);
        }
        // An ambient light that is no number refuses the registries, as vanilla's codec does.
        for value in [serde_json::json!("NaN"), serde_json::Value::Null] {
            let mut invalid = json.clone();
            invalid["ambient_light"] = value;
            let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
            registries.registries.insert(
                "minecraft:dimension_type".into(),
                vec![(
                    "minecraft:the_nether".into(),
                    Some(horizon_client::scoreboard::json_to_tag(&invalid)),
                )],
            );
            let why = game.set_registries(Arc::new(registries)).unwrap_err();
            assert!(why.to_string().contains("ambient_light"), "{why}");
        }
        let min = f64::from(1.0E-5_f32);
        let max = 30_000_000.0_f64;
        for (value, valid) in [
            (min.next_down(), false),
            (min, true),
            (min.next_up(), true),
            (max.next_down(), true),
            (max, true),
            (max.next_up(), false),
            (f64::from_bits(1), false),
        ] {
            let mut boundary = json.clone();
            boundary["coordinate_scale"] = serde_json::json!(value);
            // Vanilla uses Codec.FLOAT, not a unit-interval ambient-light codec.
            boundary["ambient_light"] = serde_json::json!(1.1);
            let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
            registries.registries.insert(
                "minecraft:dimension_type".into(),
                vec![(
                    "minecraft:the_nether".into(),
                    Some(horizon_client::scoreboard::json_to_tag(&boundary)),
                )],
            );
            game.set_registries(Arc::new(registries)).unwrap();
            game.enter_remote_dimension(&spawn, false, Reason::Other);
            assert_eq!(
                game.dimension_type().coordinate_scale,
                if valid { value } else { 8.0 }
            );
            if valid {
                assert_eq!(game.dimension_type().ambient_light, 1.1);
            }
        }
        for ambient in [1.5_f32, -0.5_f32] {
            let mut legal = json.clone();
            legal["ambient_light"] = serde_json::json!(ambient);
            let block_limit = if ambient > 0.0 { 15 } else { 0 };
            legal["monster_spawn_block_light_limit"] = serde_json::json!(block_limit);
            let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
            registries.registries.insert(
                "minecraft:dimension_type".into(),
                vec![(
                    "test:type".into(),
                    Some(horizon_client::scoreboard::json_to_tag(&legal)),
                )],
            );
            game.set_registries(Arc::new(registries)).unwrap();
            game.enter_remote_dimension(&spawn, false, Reason::Other);
            assert_eq!(game.dimension_type().coordinate_scale, 4.0);
            assert_eq!(game.dimension_type().ambient_light, ambient);
            assert_eq!(
                game.dimension_type().monster_spawn_block_light_limit,
                block_limit
            );
            let level = game.level("test:pocket").unwrap();
            assert_eq!(level.dimension_type(game).unwrap().ambient_light, ambient);
        }
        // Disconnect drops the connection-owned table; the server table is untouched.
        let lifetime = Arc::downgrade(game.remote.as_ref().unwrap().level_facts.as_ref().unwrap());
        game.leave_server(None).unwrap();
        assert!(
            lifetime.upgrade().is_none(),
            "connection facts must be released"
        );
        assert_eq!(DimensionFacts::of_level(stale_key).coordinate_scale, 19.0);
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "SecondFactsSession").unwrap();
        let key = horizon_core::LevelKey::parse("test:pocket").unwrap();
        assert_eq!(game.dimension_facts_for(key).coordinate_scale, 1.0);
    });
}

/// The `both` handle reads answer on a client from its own copy: the local
/// player's health, effects, equipment and last death, the blocks and time
/// of day of the level it shows and the entities it tracks.
#[test]
#[ignore = "daily"]
fn client_handle_reads_answer_from_the_clients_copy() {
    use horizon_client::first_person::Hand;
    use mod_api::{EntityRef, EquipmentSlot, GlobalPos};

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "HandleReadTest").unwrap();
        let spawn = SpawnInfo {
            last_death: Some(play::GlobalPos {
                dimension: "minecraft:the_nether".into(),
                pos: [4, 70, -9],
            }),
            ..overworld_spawn(1, true)
        };
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(1.5, 65.0, -2.5)).unwrap());
        game.yaw = 90.0;
        game.pitch = 10.0;

        // The local player and the level it shows.
        let player = game.local_player().unwrap();
        let me = player.entity();
        let living = game.living(me).unwrap();
        let level = game.level("minecraft:overworld").unwrap();
        assert!(game.level("minecraft:the_nether").is_none());
        assert_eq!(me.position(game), Some([1.5, 65.0, -2.5]));
        assert_eq!(me.rotation(game), Some([90.0, 10.0]));
        game.player.as_mut().unwrap().velocity = Vec3::new(0.0, -0.5, 0.25);
        assert_eq!(me.velocity(game), Some([0.0, -0.5, 0.25]));

        // Last death: the login/respawn packet's, as a GlobalPos.
        let died = player.last_death_location(game).unwrap();
        assert_eq!(died.dimension().to_string(), "minecraft:the_nether");
        let pos = died.pos();
        assert_eq!([pos.x, pos.y, pos.z], [4, 70, -9]);
        let _: GlobalPos = died;

        // The server syncs air through Entity.DATA_AIR_SUPPLY_ID.
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 7,
            values: vec![(1, serializer::INT, Value::Int(173))],
        }))
        .unwrap();
        assert_eq!(me.air_supply(game), Some(173));
        assert_eq!(me.max_air_supply(game), Some(300));

        // Health, maximum health, effects and equipment come from the packets.
        game.handle_packet(C::SetHealth(play::SetHealth {
            health: 14.0,
            food: 20,
            saturation: 5.0,
        }))
        .unwrap();
        assert_eq!(living.health(game), Some(14.0));
        assert_eq!(living.max_health(game), Some(20.0));
        let speed = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:mob_effect")
            .unwrap()
            .id("minecraft:speed")
            .unwrap();
        assert_eq!(living.effects(game), Some(Vec::new()));
        assert!(
            living
                .effect(
                    game,
                    mod_platform::__private::part_tests::effect_key("minecraft:speed")
                )
                .is_none()
        );
        game.handle_packet(C::UpdateMobEffect(play::UpdateMobEffect {
            id: 7,
            effect: speed,
            amplifier: 1,
            duration: 600,
            flags: 2,
        }))
        .unwrap();
        let effect = living
            .effect(
                game,
                mod_platform::__private::part_tests::effect_key("minecraft:speed"),
            )
            .unwrap();
        assert_eq!((effect.duration, effect.amplifier), (600, 1));
        assert_eq!(living.effects(game).unwrap().len(), 1);
        let stone = Some(horizon_protocol::item::Stack::new(
            game.item_id("minecraft:stone"),
            3,
        ));
        game.handle_packet(C::SetPlayerInventory(play::SetPlayerInventory {
            slot: 0,
            item: stone,
        }))
        .unwrap();
        let held = living.hand_item(game, Hand::Main).unwrap();
        assert_eq!(
            (
                mod_api::__private::item_key_id(held.item()).unwrap(),
                held.count()
            ),
            ("minecraft:stone", 3)
        );
        assert_eq!(living.equipment(game, EquipmentSlot::Head), None);
        assert_eq!(living.hand_item(game, Hand::Off), None);

        // Blocks of the chunks the client holds; nothing loads another.
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let chunks = game.world.chunks.len();
        let at = [3, 64, 5];
        assert!(level.is_loaded(game, at));
        assert!(!level.is_loaded(game, [160, 64, 0]));
        game.handle_packet(C::BlockUpdate(play::BlockUpdate { pos: at, state: 1 }))
            .unwrap();
        assert_eq!(
            level
                .block(game, at)
                .and_then(mod_api::__private::block_key_id),
            Some("minecraft:stone")
        );
        assert!(level.block_state(game, at).is_some());
        assert_eq!(level.block(game, [160, 64, 0]), None);
        assert_eq!(level.block_property(game, [160, 64, 0], "facing"), None);
        assert_eq!(game.world.chunks.len(), chunks);

        // The time of day, as the server's clock last set it.
        game.set_registries({
            let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
            registries.registries.insert(
                "minecraft:world_clock".into(),
                vec![("minecraft:overworld".into(), None)],
            );
            Arc::new(registries)
        })
        .unwrap();
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 100,
            clocks: vec![play::ClockState {
                clock: 0,
                total_ticks: 30_000,
                partial_tick: 0.0,
                rate: 1.0,
            }],
        }))
        .unwrap();
        assert_eq!(level.day_time(game), Some(30_000));

        // An entity the server told the client of; others read None.
        let pig = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:pig")
            .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 31,
            uuid: 9,
            kind: pig,
            position: [10.0, 64.0, 12.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 64,
            head_yaw: 64,
            data: 0,
        }))
        .unwrap();
        let other = game.entity(31).unwrap();
        assert_eq!(other.position(game), Some([10.0, 64.0, 12.0]));
        assert!(other.velocity(game).is_some());
        assert!(other.rotation(game).is_some());
        assert_eq!(other.air_supply(game), None);
        assert_eq!(other.max_air_supply(game), None);
        assert!(game.living(other).is_none(), "only the local player");
        assert!(game.entity(99).is_none());
        let untracked = EntityRef::new(me.epoch(), 99);
        assert_eq!(untracked.position(game), None);
        assert_eq!(untracked.velocity(game), None);

        // A replaced level retires the handles.
        let mut other_level = spawn.clone();
        other_level.dimension = "test:other_overworld".into();
        game.enter_remote_dimension(&other_level, true, Reason::Other);
        assert_eq!(me.position(game), None);
        assert_eq!(me.air_supply(game), None);
        assert_eq!(me.max_air_supply(game), None);
        assert_eq!(living.health(game), None);
        assert_eq!(level.block(game, at), None);
        assert!(!level.is_loaded(game, at));
        assert_eq!(level.day_time(game), None);
        assert_eq!(player.last_death_location(game), None);

        // The server's role keeps its own reads: a client handle names nothing there.
        game.options.execution_role = ExecutionRole::IntegratedServer;
        assert_eq!(game.native_entity_target(untracked), None);
    });
}

#[test]
#[ignore = "daily"]
fn client_day_time_reads_overworld_clock_across_packets_and_levels() {
    use mod_api::LevelRef;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ClockReadTest").unwrap();
        let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
        let dimensions = vec![
            ("minecraft:overworld".into(), None),
            ("minecraft:the_end".into(), None),
            ("minecraft:the_nether".into(), None),
        ];
        registries
            .registries
            .insert("minecraft:world_clock".into(), dimensions[..2].to_vec());
        registries
            .registries
            .insert("minecraft:dimension_type".into(), dimensions);
        let registries = Arc::new(registries);
        game.set_registries(registries.clone()).unwrap();
        let mut spawn = play::SpawnInfo {
            dimension_type: 1,
            dimension: "minecraft:the_end".into(),
            game_type: 1,
            previous_game_type: None,
            flat: true,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        };
        let login = |spawn| {
            C::Login(play::Login {
                player_id: 7,
                hardcore: false,
                levels: vec!["minecraft:overworld".into(), "minecraft:the_end".into()],
                max_players: 1,
                chunk_radius: 2,
                simulation_distance: 2,
                reduced_debug_info: false,
                show_death_screen: true,
                limited_crafting: false,
                spawn,
                online_mode: false,
                enforces_secure_chat: false,
            })
        };
        let state = |clock, total_ticks, partial_tick, rate| play::ClockState {
            clock,
            total_ticks,
            partial_tick,
            rate,
        };
        game.handle_packet(login(spawn.clone())).unwrap();
        let end = game.level("minecraft:the_end").unwrap();
        let wrong_level = LevelRef::new(end.epoch(), mod_api::DimensionKey::OVERWORLD);
        assert_eq!(wrong_level.day_time(game), None);
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 100,
            clocks: vec![state(0, 30_000, 0.0, 1.0), state(1, 100, 0.0, 1.0)],
        }))
        .unwrap();
        assert_eq!(end.day_time(game), Some(30_000));
        assert_eq!(
            game.world.day_time, 100,
            "the sky follows the End default clock"
        );

        // An Overworld-only update must not select it as the End sky clock.
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 104,
            clocks: vec![state(0, 40_000, 0.75, 0.5)],
        }))
        .unwrap();
        assert_eq!(end.day_time(game), Some(40_000));
        assert_eq!(game.world.day_time, 104);
        game.tick_remote_level().unwrap();
        assert_eq!(end.day_time(game), Some(40_001));
        assert_eq!(game.world.day_time, 105);
        game.tick_remote_level().unwrap();
        assert_eq!(end.day_time(game), Some(40_001));
        assert_eq!(game.world.day_time, 106);

        // Empty time syncs advance every retained clock by the game-time delta.
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 110,
            clocks: vec![],
        }))
        .unwrap();
        assert_eq!(end.day_time(game), Some(40_003));
        assert_eq!(game.world.day_time, 110);
        // A paused clock stays put even while the client's game time runs.
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 110,
            clocks: vec![state(0, 50_000, 0.25, 0.0)],
        }))
        .unwrap();
        game.tick_remote_level().unwrap();
        assert_eq!(end.day_time(game), Some(50_000));
        assert_eq!(game.world.day_time, 111);

        // A frozen world ticks neither clock; packets still catch both up.
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 111,
            clocks: vec![state(0, 60_000, 0.0, 2.0)],
        }))
        .unwrap();
        game.handle_packet(C::TickingState(play::TickingState {
            rate: 20.0,
            frozen: true,
        }))
        .unwrap();
        game.tick_remote_level().unwrap();
        assert_eq!(game.world.game_time, 111);
        assert_eq!(end.day_time(game), Some(60_000));
        assert_eq!(game.world.day_time, 111);
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 114,
            clocks: vec![],
        }))
        .unwrap();
        assert_eq!(end.day_time(game), Some(60_006));
        assert_eq!(game.world.day_time, 114);
        // Backward corrections use the same signed delta and fractional state.
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 113,
            clocks: vec![],
        }))
        .unwrap();
        assert_eq!(end.day_time(game), Some(60_004));
        assert_eq!(game.world.day_time, 113);
        game.handle_packet(C::TickingState(play::TickingState {
            rate: 20.0,
            frozen: false,
        }))
        .unwrap();

        // Same-level respawn keeps the epoch and clocks, but replaces the
        // local player and its mood handler, with or without entity data.
        for keep in [0, 2] {
            game.ambience.moodiness = 0.375;
            game.handle_packet(C::Respawn(play::Respawn {
                spawn: spawn.clone(),
                keep,
            }))
            .unwrap();
            assert_eq!(game.ambience.moodiness, 0.0);
            assert_eq!(end.day_time(game), Some(60_004));
        }
        spawn.dimension_type = 0;
        spawn.dimension = "minecraft:overworld".into();
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn.clone(),
            keep: 0,
        }))
        .unwrap();
        assert_eq!(end.day_time(game), None);
        let overworld = game.level("minecraft:overworld").unwrap();
        assert_eq!(overworld.day_time(game), Some(60_004));
        assert_eq!(
            game.world.day_time, 60_004,
            "select the new default from retained clocks"
        );
        game.tick_remote_level().unwrap();
        assert_eq!(overworld.day_time(game), Some(60_006));
        assert_eq!(game.world.day_time, 60_006);

        // A dimension without a default clock must not select the prior one.
        spawn.dimension_type = 2;
        spawn.dimension = "minecraft:the_nether".into();
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn.clone(),
            keep: 0,
        }))
        .unwrap();
        let nether = game.level("minecraft:the_nether").unwrap();
        assert_eq!(overworld.day_time(game), None);
        assert_eq!(nether.day_time(game), Some(60_006));
        assert_eq!(game.world.day_time, 0);

        // Login starts a new listener epoch, even on the same connection.
        game.handle_packet(login(spawn.clone())).unwrap();
        assert_eq!(nether.day_time(game), None);
        let fresh = game.level("minecraft:the_nether").unwrap();
        assert_eq!(fresh.day_time(game), Some(0));
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 1,
            clocks: vec![],
        }))
        .unwrap();
        assert_eq!(
            fresh.day_time(game),
            Some(1),
            "the new clock anchor and rate are fresh too"
        );
        game.handle_packet(C::SetTime(play::SetTime {
            game_time: 1,
            clocks: vec![state(0, 7_000, 0.0, 1.0)],
        }))
        .unwrap();
        assert_eq!(fresh.day_time(game), Some(7_000));
        assert_eq!(game.world.day_time, 0);
        game.client_logging_out();
        assert_eq!(fresh.day_time(game), None);
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ClockReadTest").unwrap();
        assert_eq!(fresh.day_time(game), None);
        game.set_registries(registries).unwrap();
        game.handle_packet(login(spawn)).unwrap();
        let reconnected = game.level("minecraft:the_nether").unwrap();
        assert_eq!(fresh.day_time(game), None);
        assert_eq!(reconnected.day_time(game), Some(0));
    });
}

/// `LevelRenderer.extractVisibleEntities` leaves out the camera entity while the view is attached
/// to it, its name tag with it. A server filming from a named armor stand (GameUI names its
/// stand "Switch back to first person (F5)") shows that name only once F5 detaches the view.
#[test]
#[ignore = "daily"]
fn the_camera_entitys_name_tag_shows_only_once_the_view_detaches() {
    use super::super::native_lifecycle::NativeLifecycle;
    use horizon_client::{entities::ArmorStand, text::Text};

    with_client_game(|game| {
        game.native_lifecycle = NativeLifecycle::default();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "CameraNameTest").unwrap();
        spawn_spectator(game);
        let mut stand = ArmorStand::new(42, Vec3::new(0.5, 64.0, 0.5), 0.0);
        stand.custom_name = Some(Text::literal("Switch back to first person (F5)"));
        stand.name_visible = true;
        game.armor_stands.push(stand);
        let hint = vec!["Switch back to first person (F5)".to_owned()];
        let behind = glam::DVec3::new(0.5, 65.0, -3.5);
        assert_eq!(game.shown_name_tags(behind), hint, "a stand shows its name");
        game.remote_set_camera(42);
        assert_eq!(game.remote_camera_id(), Some(42));
        game.view.detached = false;
        let eye = glam::DVec3::new(0.5, 65.7775, 0.5);
        assert!(
            game.shown_name_tags(eye).is_empty(),
            "the stand the view is attached to draws no name"
        );
        game.view.detached = true;
        assert_eq!(game.shown_name_tags(behind), hint, "F5 shows it again");
    });
}

/// `LivingEntityRenderer.shouldShowName` asks for the viewer's team, which a server lists under
/// the profile name: `hideForOtherTeams` hides a player's name from another team's viewer, and
/// shows it to a teammate and to a viewer on no team.
#[test]
#[ignore = "daily"]
fn a_servers_viewer_is_on_its_team_by_its_profile_name() {
    use super::super::native_lifecycle::NativeLifecycle;
    use horizon_client::scoreboard::Visibility;

    with_client_game(|game| {
        game.native_lifecycle = NativeLifecycle::default();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ViewerTeamTest").unwrap();
        spawn_spectator(game);
        let remote = game.remote.as_mut().unwrap();
        remote.profile_name = "Viewer".into();
        remote.level_players.insert(66, 789);
        remote.players.insert(789, "Other".into());
        let kind = remote.player_type.as_ref().unwrap().clone();
        let at = Vec3::new(0.5, 64.0, 0.5);
        game.mobs.push(Mob::new(66, kind, at, 0.0));
        let board = &mut game.score.board;
        board.add_team("red").nametag_visibility = Visibility::HideForOtherTeams;
        board.add_team("blue");
        board.add_to_team("Other", "red");
        let from = glam::DVec3::new(0.5, 65.0, -3.5);
        for (team, tags) in [(None, 1), (Some("red"), 1), (Some("blue"), 0)] {
            if let Some(team) = team {
                game.score.board.add_to_team("Viewer", team);
            }
            assert_eq!(game.shown_name_tags(from).len(), tags, "viewer on {team:?}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn client_camera_entity_keeps_the_view_after_removal() {
    use super::super::{Game, native_lifecycle::NativeLifecycle};
    use mod_api::ClientHost;

    with_client_game(|game| {
        let camera = |game: &Game<'_>| (game as &dyn ClientHost).camera_entity();
        assert!(camera(game).is_none(), "the fixture has no player");
        game.native_lifecycle = NativeLifecycle::default();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "CameraReadTest").unwrap();
        let mut spawn = spawn_spectator(game);
        assert!(camera(game).is_none(), "a level alone has no player");
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let local = camera(game).unwrap();
        assert_eq!(
            local.id(),
            7,
            "use the remote identity, not PlayerMotion's default"
        );
        assert_eq!(local.position(game), Some([0.0; 3]));

        let creeper = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:creeper")
            .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 31,
            uuid: 9,
            kind: creeper,
            position: [10.0, 64.0, 12.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        game.remote_set_camera(31);
        assert!(!game.controls_camera());
        assert!(!game.camera_is_local_player());
        // The spectated entity expiring locally (no removal packet yet):
        // `Minecraft.cameraEntity` keeps the object, so the retained view is
        // still the selected camera and the fog follows it, not the local player.
        let creeper_mob = game.mobs.iter().find(|m| m.id == 31).unwrap().clone();
        game.mobs.retain(|m| m.id != 31);
        assert!(!game.camera_is_local_player());
        assert!(!game.controls_camera(), "the stored camera id is still set");
        game.mobs.push(creeper_mob);
        game.view.detached = true;
        assert!(
            !game.hides_as_camera(31),
            "a detached camera keeps its entity visible"
        );
        game.view.detached = false;
        assert!(game.hides_as_camera(31));
        assert!(game.spectated_post_effect.is_some());
        let attached = camera(game).unwrap();
        game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![99] }))
            .unwrap();
        assert_eq!(camera(game), Some(attached));
        assert_eq!(attached.id(), 31);
        assert_eq!(attached.position(game), Some([10.0, 64.0, 12.0]));
        game.handle_packet(C::SetCamera(play::SetCamera { camera_id: 99 }))
            .unwrap();
        assert_eq!(
            camera(game),
            Some(attached),
            "unknown packet targets are ignored"
        );
        // `ClientLevel.removeEntity` and `addEntity` call no `setCameraEntity`: the view stays
        // where the creeper was, and does not go to the entity that takes its id, nor to one
        // with the lowest id there is.
        let add = |id: i32, x: f64| {
            C::AddEntity(play::AddEntity {
                id,
                uuid: x as u128,
                kind: creeper,
                position: [x, 64.0, 12.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            })
        };
        let removal = || C::RemoveEntities(play::RemoveEntities { ids: vec![31] });
        for leaves in [
            vec![removal()],
            vec![add(31, 20.0)],
            vec![removal(), add(31, 20.0), add(i32::MIN, 30.0)],
        ] {
            game.handle_packet(removal()).unwrap();
            game.handle_packet(add(31, 10.0)).unwrap();
            game.remote_set_camera(31);
            for packet in leaves {
                game.handle_packet(packet).unwrap();
            }
            let view = game.spectated_camera_snapshot().unwrap();
            assert_eq!(view.position, [10.0, 64.0, 12.0]);
            assert_eq!(game.remote_camera_uuid(), Some(10), "the locator bar's");
            assert!(!game.controls_camera(), "the player still sends no moves");
            assert_eq!(camera(game).unwrap().id(), 31);
            assert!(!game.hides_as_camera(31) && !game.hides_as_camera(i32::MIN as u32));
            let effect = game.spectated_post_effect;
            assert!(effect.is_some());
            game.check_entity_post_effect(false);
            assert_eq!(game.spectated_post_effect, None, "third person");
            game.check_entity_post_effect(true);
            assert_eq!(game.spectated_post_effect, effect, "and back");
        }
        game.handle_packet(C::SetCamera(play::SetCamera { camera_id: 7 }))
            .unwrap();
        assert_eq!(camera(game), Some(local));
        assert!(
            game.controls_camera(),
            "movement input and position packets are enabled"
        );
        assert!(game.spectated_post_effect.is_none());

        game.title = Some(game.new_title(game.save.root.clone()));
        assert!(
            camera(game).is_none(),
            "the title screen has no camera entity"
        );
        game.title = None;
        assert_eq!(camera(game), Some(local));

        spawn.dimension = "test:other_overworld".into();
        game.handle_packet(C::Respawn(play::Respawn { spawn, keep: 0 }))
            .unwrap();
        assert!(
            camera(game).is_none(),
            "replacement waits for its new player"
        );
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let fresh = camera(game).unwrap();
        assert_eq!(fresh.id(), local.id());
        assert_ne!(fresh.epoch(), local.epoch());
        assert_eq!(local.position(game), None, "old level handles stay stale");
        assert_eq!(fresh.position(game), Some([0.0; 3]));
        game.client_logging_out();
        assert!(camera(game).is_none());
        assert_eq!(fresh.position(game), None);
    });
}

/// `ClientPacketListener.createEntityFromPacket`: an `AddEntity` for a
/// player with no player-info entry is refused whole — the entity under
/// its id, the camera on it and its bound sound stay put — until the
/// roster entry arrives, after which the admitted replacement spawns
/// and the view stays where the camera entity was. Later packets for the
/// refused player create no stub entity.
#[test]
#[ignore = "daily"]
fn add_entity_refuses_a_player_with_no_player_info_entry() {
    use super::super::native_lifecycle::NativeLifecycle;
    use horizon_protocol::packets::play::MoveEntity;
    use mod_api::ClientHost;

    with_client_game(|game| {
        game.native_lifecycle = NativeLifecycle::default();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "RosterGateTest").unwrap();
        spawn_spectator(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        assert!(
            (game as &dyn ClientHost).camera_entity().is_some(),
            "the local player is the camera"
        );

        let kind = |name: &str| {
            game.remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id(name)
                .unwrap()
        };
        let creeper = kind("minecraft:creeper");
        let player = kind("minecraft:player");
        let stranger: u128 = 0x2222_3333_4444_5555_6666_7777_8888_9999;
        let add_player = |id: i32| {
            C::AddEntity(play::AddEntity {
                id,
                uuid: stranger,
                kind: player,
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            })
        };

        // The camera entity, with a sound bound to it.
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 31,
            uuid: 9,
            kind: creeper,
            position: [10.0, 64.0, 12.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        game.audio.engine.loaded = true;
        game.audio.engine.registry.add_file(
            "minecraft",
            br#"{"entity.creeper.ambient": {"sounds": ["creeper"]}}"#,
            &|_, _| true,
        );
        game.handle_packet(C::SoundEntity(play::SoundEntity {
            sound: (0, Some(("minecraft:entity.creeper.ambient".into(), None))),
            source: mod_api::SoundSource::Players as i32,
            id: 31,
            volume: 2.0,
            pitch: 0.5,
            seed: -17,
        }))
        .unwrap();
        let bound = game.audio.engine.bound_entities();
        assert_eq!(bound.len(), 1, "the creeper's sound binds to it");
        assert_eq!(bound[0].id, 31);
        assert!(!bound[0].state().removed);
        game.remote_set_camera(31);
        assert!(!game.controls_camera());
        assert!(game.hides_as_camera(31));
        assert!(game.spectated_post_effect.is_some());

        // No roster entry yet: the packet changes nothing at all.
        game.handle_packet(add_player(31)).unwrap();
        let remote = game.remote.as_ref().unwrap();
        assert_eq!(remote.entities[&31].kind, "minecraft:creeper");
        assert_eq!(remote.entities[&31].position, [10.0, 64.0, 12.0]);
        assert_eq!(game.remote_camera_id(), Some(31));
        assert_eq!(remote.level_players.get(&31), None);
        assert!(!remote.seen_players.contains(&stranger));
        assert!(!bound[0].state().removed, "its sound is untouched");
        assert!(!game.controls_camera());
        assert!(game.hides_as_camera(31));
        assert!(game.spectated_post_effect.is_some());
        assert_eq!(
            game.persist.uuids.get(&31),
            Some(&horizon_client::lan::playerdata::uuid_ints(9)),
            "the creeper keeps its UUID"
        );

        // Later packets for the refused player (a fresh id) spawn nothing.
        game.handle_packet(add_player(32)).unwrap();
        game.handle_packet(C::MoveEntityRot(play::MoveEntityRot(MoveEntity {
            id: 32,
            delta: None,
            rotation: Some((64, 0)),
            on_ground: true,
        })))
        .unwrap();
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 32,
            values: vec![(6, 0, Value::Id(5))],
        }))
        .unwrap();
        game.handle_packet(C::SetEquipment(play::SetEquipment {
            id: 32,
            slots: vec![(0, None)],
        }))
        .unwrap();
        let remote = game.remote.as_ref().unwrap();
        assert!(!remote.entities.contains_key(&32));
        assert_eq!(remote.level_players.get(&32), None);
        assert!(!remote.seen_players.contains(&stranger));
        assert!(game.mobs.iter().all(|m| m.id != 32));

        // The roster entry arrives (unlisted): the same packet now spawns
        // the player in the creeper's place, where the view stays.
        game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1,
            entries: vec![play::PlayerInfo {
                uuid: stranger,
                name: Some("Stranger".into()),
                listed: Some(false),
                ..Default::default()
            }],
        }))
        .unwrap();
        game.handle_packet(add_player(31)).unwrap();
        let remote = game.remote.as_ref().unwrap();
        assert_eq!(remote.entities[&31].kind, "minecraft:player");
        assert_eq!(remote.level_players.get(&31), Some(&stranger));
        assert!(remote.seen_players.contains(&stranger));
        assert_eq!(
            game.remote_camera_id(),
            None,
            "the player is not the camera"
        );
        assert!(!game.controls_camera());
        let view = game.spectated_camera_snapshot().unwrap();
        assert_eq!(view.position, [10.0, 64.0, 12.0]);
        assert!(!game.hides_as_camera(31));
        assert!(game.spectated_post_effect.is_some());
        assert!(
            bound[0].state().removed,
            "the admitted replacement retires the old sound"
        );
        assert_eq!(
            game.persist.uuids.get(&31),
            Some(&horizon_client::lan::playerdata::uuid_ints(stranger))
        );
        let mob = game.mobs.iter().find(|m| m.id == 31).unwrap();
        assert_eq!(&*mob.kind.id, "minecraft:player");
    });
}

/// The roster gate is the `tab_players` entry alone: a player the server
/// sent player info for but did not list still spawns, and is a seen
/// player in the level.
#[test]
#[ignore = "daily"]
fn add_entity_spawns_a_known_but_unlisted_player() {
    use super::super::native_lifecycle::NativeLifecycle;

    with_client_game(|game| {
        game.native_lifecycle = NativeLifecycle::default();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "UnlistedPlayerTest").unwrap();
        spawn_spectator(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());

        let known: u128 = 0x1111_2222_3333_4444_5555_6666_7777_8888;
        game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1,
            entries: vec![play::PlayerInfo {
                uuid: known,
                name: Some("Known".into()),
                listed: Some(false),
                ..Default::default()
            }],
        }))
        .unwrap();
        let remote = game.remote.as_ref().unwrap();
        assert!(remote.tab_players.contains_key(&known));
        assert!(!remote.listed.contains(&known), "known, but unlisted");

        let player = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:player")
            .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 41,
            uuid: known,
            kind: player,
            position: [3.0, 64.0, 3.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        let remote = game.remote.as_ref().unwrap();
        assert_eq!(remote.entities[&41].kind, "minecraft:player");
        assert_eq!(remote.level_players.get(&41), Some(&known));
        assert!(remote.seen_players.contains(&known));
        let mob = game.mobs.iter().find(|m| m.id == 41).unwrap();
        assert_eq!(&*mob.kind.id, "minecraft:player");
    });
}

/// The local player's own state reads answer on a client from what the
/// server sent it (`LocalPlayer`); another player reads None there.
#[test]
#[ignore = "daily"]
fn client_player_reads_answer_from_the_local_players_copy() {
    use mod_api::{EntityRef, GameMode};

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "PlayerReadTest").unwrap();
        spawn_menu_test(game);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 65.0, 0.5)).unwrap());
        let player = game.local_player().unwrap();

        // Survival, as the login packet left it: building allowed, no flight.
        assert_eq!(player.game_mode(game), Some(GameMode::Survival));
        assert_eq!(player.may_build(game), Some(true));
        assert_eq!(player.abilities(game).map(|a| a.may_fly), Some(false));

        // CHANGE_GAME_MODE to adventure: no building; then the abilities packet.
        game.handle_packet(C::GameEvent(play::GameEvent {
            event: 3,
            param: 2.0,
        }))
        .unwrap();
        assert_eq!(player.game_mode(game), Some(GameMode::Adventure));
        assert_eq!(player.is_creative(game), Some(false));
        assert_eq!(player.is_spectator(game), Some(false));
        assert_eq!(player.may_build(game), Some(false));
        game.handle_packet(C::PlayerAbilities(play::PlayerAbilities {
            flags: 4 | 2,
            flying_speed: 0.1,
            walking_speed: 0.2,
        }))
        .unwrap();
        let abilities = player.abilities(game).unwrap();
        assert!(abilities.may_fly && abilities.flying && !abilities.invulnerable);
        assert!(!abilities.may_build);
        assert_eq!((abilities.fly_speed, abilities.walk_speed), (0.1, 0.2));
        // A double jump toggles flight on the client first, and the server sends no
        // abilities back: the read follows the body (`LocalPlayer.getAbilities()`).
        game.player.as_mut().unwrap().flying = false;
        assert_eq!(player.abilities(game).map(|a| a.flying), Some(false));
        game.handle_packet(C::PlayerAbilities(play::PlayerAbilities {
            flags: 4,
            flying_speed: 0.1,
            walking_speed: 0.2,
        }))
        .unwrap();
        game.player.as_mut().unwrap().flying = true;
        assert_eq!(player.abilities(game).map(|a| a.flying), Some(true));

        // Food from SetHealth; exhaustion stays the documented 0 until the channel delivers it.
        game.handle_packet(C::SetHealth(play::SetHealth {
            health: 20.0,
            food: 5,
            saturation: 1.5,
        }))
        .unwrap();
        let food = player.food(game).unwrap();
        assert_eq!(
            (food.level, food.saturation, food.exhaustion),
            (5, 1.5, 0.0)
        );
        assert_eq!(game.remote.as_ref().unwrap().exhaustion, None);
        game.handle_packet(C::CustomPayload(
            horizon_protocol::packets::configuration::CustomPayload {
                channel: horizon_protocol::exhaustion_sync::CHANNEL.into(),
                data: horizon_protocol::exhaustion_sync::encode(1.25).unwrap(),
            },
        ))
        .unwrap();
        let food = player.food(game).unwrap();
        assert_eq!(
            (food.level, food.saturation, food.exhaustion),
            (5, 1.5, 1.25)
        );
        assert_eq!(game.remote.as_ref().unwrap().exhaustion, Some(1.25));
        assert_eq!(player.needs_food(game), Some(true));
        assert_eq!(player.has_enough_food(game), Some(false));

        // The hotbar slot and the experience the server set.
        game.handle_packet(C::SetHeldSlot(play::SetHeldSlot { slot: 4 }))
            .unwrap();
        assert_eq!(player.selected_slot(game), Some(4));
        game.handle_packet(C::SetExperience(play::SetExperience {
            progress: 0.25,
            level: 3,
            total: 30,
        }))
        .unwrap();
        let xp = player.experience(game).unwrap();
        assert_eq!((xp.level, xp.progress, xp.total), (3, 0.25, 30));
        assert_eq!(player.xp_needed_for_next_level(game), Some(13));

        // The main inventory retains typed stacks and their damage, in slot order.
        let mut stack = ItemStack::new("minecraft:diamond_pickaxe", 1);
        stack.damage = 7;
        game.inventory.fill(None);
        game.inventory[3] = Some(stack.clone());
        game.inventory[8] = Some(ItemStack::new("minecraft:stone", 12));
        assert_eq!(
            player.inventory(game),
            Some(
                vec![
                    stack,
                    horizon_client::items::ItemStack::new("minecraft:stone", 12)
                ]
                .try_into_api()
                .unwrap()
            )
        );

        // The body's own movement state, which the client keeps itself (`LocalPlayer`).
        let me = player.entity();
        assert_eq!(me.is_sprinting(game), Some(false));
        assert_eq!(me.is_in_water(game), Some(false));
        let body = game.player.as_mut().unwrap();
        body.sprinting = true;
        body.fluids.was_touching_water = true;
        body.pose = horizon_client::pose::Pose::Crouching;
        assert_eq!(me.is_sprinting(game), Some(true));
        assert_eq!(me.is_in_water(game), Some(true));
        assert_eq!(me.is_in_lava(game), Some(false));
        assert_eq!(me.is_crouching(game), Some(true));

        // Another player: the client isn't sent their state.
        let epoch = player.entity().epoch();
        let other = mod_api::__private::game::player_ref(EntityRef::new(epoch, 8), 43);
        assert_eq!(other.entity().is_sprinting(game), None);
        assert_eq!(other.game_mode(game), None);
        assert_eq!(other.food(game), None);
        assert_eq!(other.selected_slot(game), None);
        assert_eq!(other.inventory(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn client_epochs_follow_level_replacement_and_logout() {
    use super::super::native_lifecycle::NativeLifecycle;
    use horizon_protocol::packets::play::{Clientbound, Respawn};
    use mod_api::{CrosshairTarget, EntityRef};

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        game.native_lifecycle = NativeLifecycle::default();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EpochTest").unwrap();
        // A transport alone has no ClientLevel yet.
        assert!(game.native_lifecycle.epoch().is_none());
        let mut spawn = overworld_spawn(1, true);
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        let joined = game.native_lifecycle.epoch().unwrap();
        let old = EntityRef::new(joined, 12);
        let remote = game.remote.as_mut().unwrap();
        remote.menu.set(Some((7, "minecraft:generic_9x3".into())));
        let open_generation = remote.menu.generation;
        game.handle_packet(Clientbound::Respawn(Respawn {
            spawn: spawn.clone(),
            keep: 0,
        }))
        .unwrap();
        assert_eq!(game.native_lifecycle.epoch(), Some(joined));
        let remote = game.remote.as_mut().unwrap();
        assert!(remote.menu.as_ref().is_none());
        assert_ne!(remote.menu.generation, open_generation);
        let inventory_generation = remote.menu.generation;
        game.handle_packet(Clientbound::Respawn(Respawn {
            spawn: spawn.clone(),
            keep: 0,
        }))
        .unwrap();
        assert_eq!(game.native_lifecycle.epoch(), Some(joined));
        let remote = game.remote.as_mut().unwrap();
        assert!(remote.menu.as_ref().is_none());
        assert_ne!(remote.menu.generation, inventory_generation);
        remote.menu.set(Some((7, "minecraft:generic_9x3".into())));
        assert_ne!(remote.menu.generation, open_generation);
        assert_ne!(remote.menu.generation, inventory_generation);

        // A different level key replaces the world even with the same
        // dimension type; IDs can be reused but old handles cannot.
        spawn.dimension = "test:other_overworld".into();
        game.enter_remote_dimension(&spawn, true, Reason::Other);
        let replaced = game.native_lifecycle.epoch().unwrap();
        assert_ne!(replaced, joined);
        let current = EntityRef::new(replaced, 12);
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs
            .push(Mob::new(12, kind, Vec3::new(0.0, 1.0, 2.0), 0.0));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.yaw = 0.0;
        game.pitch = 0.0;
        let Some(CrosshairTarget::Entity { entity, .. }) = game.crosshair_target() else {
            panic!("the crosshair hits the pig in front of the player");
        };
        assert_eq!(entity, current);
        assert!(
            game.native_entity_target(current).is_none(),
            "still server-only"
        );
        // Isolate the existing epoch check from the logical-server guard.
        game.options.execution_role = ExecutionRole::IntegratedServer;
        assert!(game.native_entity_target(current).is_some());
        assert!(game.native_entity_target(old).is_none());
        game.options.execution_role = ExecutionRole::Client;

        game.client_logging_out();
        assert!(game.native_lifecycle.epoch().is_none());
        assert!(game.crosshair_target().is_none());
        game.client_logging_out();
        assert!(game.native_lifecycle.epoch().is_none());
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EpochTest").unwrap();
        assert!(game.native_lifecycle.epoch().is_none());
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        assert_ne!(game.native_lifecycle.epoch(), Some(replaced));
        game.client_logging_out();
        assert!(game.native_lifecycle.epoch().is_none());
    });
}

#[test]
#[ignore = "daily"]
fn replay_and_memory_connections_do_not_inherit_the_replaced_session() {
    use super::super::native_entity_refs::tests::with_client_game;
    use horizon_protocol::connection::Pipe;

    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "First").unwrap();
        let first = game.remote.as_mut().unwrap();
        first.inventory_state_id = 17;
        first.menu_state_id = 8;
        first.sequence = 42;
        first.last_teleport_sequence = 40;
        first.skins.insert(1, "skins/old".into());
        first.brand = "old".into();
        first.brand_received = true;

        game.init_remote_for_replay().unwrap();
        let replay = game.remote.as_ref().unwrap();
        assert_eq!(replay.state_id_for(0), 0);
        assert_eq!(replay.state_id_for(1), 0);
        assert_eq!(replay.sequence, 0);
        assert_eq!(replay.last_teleport_sequence, -1);
        assert!(replay.skins.is_empty());
        assert_eq!(
            replay.profile,
            horizon_client::studio::recorder::RECORDER_UUID
        );
        assert_eq!(replay.brand, "horizon-studio");
        assert!(replay.logged_in && !replay.external_server);

        let (client, _next_server) = Pipe::pair();
        game.connect_local(client, "Next").unwrap();
        let next = game.remote.as_ref().unwrap();
        assert!(!next.logged_in && !next.external_server);
        assert_eq!(next.profile, 0);
        assert!(!next.brand_received);
        assert_eq!(next.brand, "unknown");
    });
}

#[test]
#[ignore = "daily"]
fn connection_and_dimension_replacement_clear_every_particle_group() {
    use super::super::native_hooks::particle_count_tests::fill;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        fill(game);
        // Include pending particles as well as live groups before replacing the connection.
        game.particles.elder_guardian();
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ParticleReset").unwrap();
        assert_eq!(game.client_particle_count(), 0);
        assert!(game.pickups.live.is_empty());
        game.tick_particles();
        assert_eq!(game.client_particle_count(), 0);
        let spawn = overworld_spawn(1, true);
        fill(game);
        game.particles.elder_guardian();
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        assert_eq!(game.client_particle_count(), 0);
        assert!(game.pickups.live.is_empty());
        game.tick_particles();
        assert_eq!(
            game.client_particle_count(),
            0,
            "pending groups cannot return in the new level"
        );
    });
}

fn air_chunk_packet(air: i32) -> impl Fn(i32, i32) -> C {
    use horizon_protocol::chunk::{ChunkData, LightData, Paletted, Section, Strategy};

    let sections: Vec<_> = (0..24)
        .map(|_| Section {
            non_empty: 0,
            fluids: 0,
            states: Paletted::from_values(&vec![air; 4096], Strategy::Blocks, 16),
            biomes: Paletted::from_values(&[0; 64], Strategy::Biomes, 2),
        })
        .collect();
    move |x, z| {
        C::LevelChunkWithLight(play::LevelChunkWithLight {
            x,
            z,
            chunk: ChunkData {
                heightmaps: Vec::new(),
                buffer: ChunkData::from_sections(&sections),
                block_entities: Vec::new(),
            },
            light: LightData {
                sky_mask: Vec::new(),
                block_mask: Vec::new(),
                empty_sky_mask: Vec::new(),
                empty_block_mask: Vec::new(),
                sky: Vec::new(),
                block: Vec::new(),
            },
        })
    }
}

#[test]
#[ignore = "daily"]
fn transient_old_cache_center_keeps_the_destination_column() {
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ProxySwitch").unwrap();
        let chunk_pkt = air_chunk_packet(game.res.facts().air.0 as i32);
        let center = |x, z| C::SetChunkCacheCenter(play::SetChunkCacheCenter { x, z });
        let radius = |distance| C::SetChunkCacheRadius(play::Distance { distance });
        let forget = |x, z| C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [x, z] });

        // Spawn backend at (0, -4) with radius 12 (view_range 31), holding (9, 1) and (0, -4).
        game.handle_packet(radius(12)).unwrap();
        game.handle_packet(center(0, -4)).unwrap();
        game.handle_packet(chunk_pkt(9, 1)).unwrap();
        game.handle_packet(chunk_pkt(0, -4)).unwrap();

        // /rtp transition: destination center & chunk (-6687, -2727) (shares ring slot with (9, 1)),
        // followed by a transient old center (0, -4), old forgets, then destination center again.
        game.handle_packet(radius(12)).unwrap();
        game.handle_packet(center(-6687, -2727)).unwrap();
        game.handle_packet(chunk_pkt(-6687, -2727)).unwrap();
        assert!(
            !game.world.chunks.contains_key(&(9, 1)),
            "slot collision must evict the old spawn column"
        );
        game.handle_packet(center(0, -4)).unwrap();
        game.handle_packet(forget(9, 1)).unwrap();
        game.handle_packet(forget(0, -4)).unwrap();
        game.handle_packet(center(-6687, -2727)).unwrap();

        assert!(
            game.world.chunks.contains_key(&(-6687, -2727)),
            "the destination column must survive the temporary old center"
        );
        assert!(game.streaming.is_lit(-6687, -2727));

        // Moving back without ForgetLevelChunk evicts distant un-forgotten columns on slot reuse,
        // while shrinking the cache radius drops columns outside the smaller storage.
        game.handle_packet(center(-6680, -2727)).unwrap();
        game.handle_packet(chunk_pkt(-6680, -2727)).unwrap();
        game.handle_packet(radius(2)).unwrap();
        assert!(game.world.chunks.contains_key(&(-6680, -2727)));
        assert!(!game.world.chunks.contains_key(&(-6687, -2727)));
    });
}

#[test]
#[ignore = "daily"]
fn replay_playback_keeps_columns_until_their_slot_is_reused() {
    use horizon_client::studio::{McprWriter, Metadata, ReplayDriver};
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = std::env::temp_dir().join(format!(
        "horizon_replay_center_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mcpr_path = dir.join("replay.mcpr");
    let mut writer = McprWriter::new(mcpr_path.clone(), Metadata::default()).unwrap();
    let encoded = C::Login(play::Login {
        player_id: 1,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: overworld_spawn(0, false),
        online_mode: false,
        enforces_secure_chat: false,
    })
    .encode();
    let mut reader = horizon_protocol::buf::Reader::new(&encoded);
    let id = reader.varint().unwrap();
    writer.write_packet(0, id, reader.rest()).unwrap();
    writer.finish(0).unwrap();
    let driver = ReplayDriver::open(&mcpr_path).unwrap();

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ReplayCenter").unwrap();
        game.replay.driver = Some(Box::new(driver));
        let chunk_pkt = air_chunk_packet(game.res.facts().air.0 as i32);

        game.handle_packet(C::SetChunkCacheRadius(play::Distance { distance: 2 }))
            .unwrap();
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 0,
            z: 0,
        }))
        .unwrap();
        game.handle_packet(chunk_pkt(0, 0)).unwrap();
        assert!(game.world.chunks.contains_key(&(0, 0)));

        // A replay plays columns outside the view too; (11, 0) shares (0, 0)'s slot and
        // must not take it from there.
        game.handle_packet(chunk_pkt(11, 0)).unwrap();
        assert!(game.world.chunks.contains_key(&(0, 0)));

        // The proxy switch's transient old centre, and back: nothing is lost.
        for x in [22, 0] {
            game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x,
                z: 0,
            }))
            .unwrap();
        }
        assert!(game.world.chunks.contains_key(&(0, 0)));

        // (11, 0) sent again once in view takes the slot, although it is resident.
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 11,
            z: 0,
        }))
        .unwrap();
        game.handle_packet(chunk_pkt(11, 0)).unwrap();
        assert!(!game.world.chunks.contains_key(&(0, 0)));
        assert!(game.world.chunks.contains_key(&(11, 0)));

        // A column in view of a new centre reuses the slot and frees its old occupant.
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 22,
            z: 0,
        }))
        .unwrap();
        game.handle_packet(chunk_pkt(22, 0)).unwrap();
        assert!(!game.world.chunks.contains_key(&(11, 0)));
        assert!(game.world.chunks.contains_key(&(22, 0)));
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "daily"]
fn client_chunk_storage_parity_fixture() {
    #[derive(Clone, Copy)]
    enum Op {
        Radius(i32),
        Center(i32, i32),
        Load(i32, i32),
        Forget(i32, i32),
    }

    let ops = [
        // 1. Proxy switch: destination arrives, transient old centre, in-range forget, return.
        Op::Radius(12),
        Op::Center(0, -4),
        Op::Load(9, 1),
        Op::Load(0, -4),
        Op::Center(-6687, -2727),
        Op::Load(-6687, -2727), // shares ring slot with (9, 1) at radius 12 -> evicts (9, 1)
        Op::Center(0, -4),
        Op::Forget(0, -4), // in-range forget
        Op::Center(-6687, -2727),
        // 2. Radius change with same storage range (0 -> 2, both storage_range = 5): keeps columns.
        Op::Radius(0),
        Op::Center(0, 0),
        Op::Load(5, 5),
        Op::Center(100, 100),
        Op::Radius(2), // same storage range: (5, 5) stays although it is out of view
        Op::Center(0, 0),
        // 3. Centre moves retaining columns, out-of-range load ignored, slot reuse evicts.
        Op::Load(0, 0),
        Op::Center(3, 3),
        Op::Load(9, 3), // 9 - 3 = 6 > storage_range(2)=5 -> ignored
        Op::Center(11, 0),
        Op::Load(11, 0), // shares slot with (0, 0) at view_range 11 -> evicts (0, 0)
        // 4. Negative coordinates and slot reuse.
        Op::Center(-5, -5),
        Op::Load(-8, -2),
        Op::Load(-10, -10),
        Op::Center(-16, -5),
        Op::Load(-19, -2), // (-19, -2) mod 11 == (-8, -2) mod 11 -> evicts (-8, -2)
        // 5. Radius grow and shrink.
        Op::Radius(4), // storage_range = 7
        Op::Load(-16, -12),
        Op::Center(-8, -5),
        Op::Load(-4, -2), // view_range 15: evicts the surviving (-19, -2)
        Op::Radius(2),    // storage_range = 5 -> drops out-of-range columns around (-8, -5)
        Op::Center(2, -4),
        Op::Load(7, -2), // view_range 11: evicts the surviving (-4, -2)
        // 6. An in-range forget drops the column.
        Op::Forget(7, -2),
        // 7. A forget after a distant centre change leaves the old slot intact.
        // On return the floor is available before its replacement arrives.
        Op::Center(20, 0),
        Op::Load(20, 0),
        Op::Center(40, 0),
        Op::Forget(20, 0),
        Op::Center(20, 0),
    ];

    let mut op_lines = Vec::with_capacity(ops.len());
    let mut state_lines = Vec::with_capacity(ops.len());

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "ChunkStorageParity").unwrap();
        let chunk_pkt = air_chunk_packet(game.res.facts().air.0 as i32);

        for op in ops {
            match op {
                Op::Radius(d) => {
                    op_lines.push(format!("radius {d}"));
                    game.handle_packet(C::SetChunkCacheRadius(play::Distance { distance: d }))
                        .unwrap();
                }
                Op::Center(x, z) => {
                    op_lines.push(format!("center {x} {z}"));
                    game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter { x, z }))
                        .unwrap();
                }
                Op::Load(x, z) => {
                    op_lines.push(format!("load {x} {z}"));
                    game.handle_packet(chunk_pkt(x, z)).unwrap();
                }
                Op::Forget(x, z) => {
                    op_lines.push(format!("forget {x} {z}"));
                    game.handle_packet(C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [x, z] }))
                        .unwrap();
                }
            }
            let mut cols: Vec<(i32, i32)> = game.world.chunks.keys().copied().collect();
            cols.sort_unstable();
            let line = if cols.is_empty() {
                "-".to_owned()
            } else {
                cols.iter()
                    .map(|(x, z)| format!("{x},{z}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            state_lines.push(line);
        }

        // Key expectations even when run standalone without HORIZON_CHUNK_STORAGE_FIXTURE.
        assert!(!game.world.chunks.contains_key(&(9, 3)));
        assert!(!game.world.chunks.contains_key(&(-8, -2)));
        assert!(!game.world.chunks.contains_key(&(-19, -2)));
        assert!(!game.world.chunks.contains_key(&(-16, -12)));
        assert!(!game.world.chunks.contains_key(&(-4, -2)));
        assert!(!game.world.chunks.contains_key(&(7, -2)));
        assert!(game.world.chunks.contains_key(&(20, 0)));
        assert!(!game.streaming.is_lit(20, 0));
        game.handle_packet(chunk_pkt(20, 0)).unwrap();
        assert!(game.streaming.is_lit(20, 0));

        // Repeat via the live batch with a floor and a mesh waiting for upload.
        let pos = [320, 64, 0];
        let mut lit = chunk_pkt(20, 0);
        let C::LevelChunkWithLight(packet) = &mut lit else {
            unreachable!()
        };
        // Y=64 is section 8, after the light layer below the world.
        packet.light.block_mask = vec![0, 0b10];
        packet.light.block = vec![vec![0xff; 2048]];
        game.handle_packet(lit).unwrap();
        assert_eq!(game.world.light(320, 64, 0) & 15, 15);
        // The separate vault, shelf and spawner renderers do not use
        // the terrain mesh. They still need a live column to draw in.
        let draws = |game: &Game| {
            let mut drawn = false;
            game.draw_block_entity_at(pos, glam::DVec3::ZERO, 0.0, &mut Vec::new(), |_| {
                drawn = true;
            });
            drawn
        };
        assert!(draws(game));
        game.server_block(pos, 1);
        game.pending_uploads.push_batch_for_chunks(
            vec![((20, 4, 0), Default::default())],
            &game.world.chunks,
            ((20, 0), 4),
            &mut Vec::new(),
        );
        assert_eq!(game.pending_uploads.len(), 1);
        for packet in [
            C::SetChunkCacheCenter(play::SetChunkCacheCenter { x: 40, z: 0 }),
            C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [20, 0] }),
            C::BlockUpdate(play::BlockUpdate { pos, state: 0 }),
            C::SetChunkCacheCenter(play::SetChunkCacheCenter { x: 20, z: 0 }),
        ] {
            game.remote.as_mut().unwrap().backlog.push_back((
                super::Received::Event(super::Event::Packet(Box::new(packet)), None),
                std::time::Instant::now(),
            ));
        }
        game.poll_remote().unwrap();
        assert_eq!(game.world.light(320, 64, 0) & 15, 0);
        assert_eq!(
            (game.world.block(320, 64, 0).0, game.pending_uploads.len()),
            (1, 0)
        );

        assert!(!draws(game));

        // ClientChunkCache.getChunk exposes that floor only inside the window.
        use horizon_client::collisions::{SceneCollisions, no_collision_empty};
        use horizon_core::geometry::Aabb;
        let bounds = Aabb::new(Vec3::new(320.1, 64.1, 0.1), Vec3::new(320.9, 64.9, 0.9));
        let forest = u32::from(game.res.biomes().id("minecraft:forest"));
        let chunk = Arc::make_mut(game.world.chunks.get_mut(&(20, 0)).unwrap());
        let section = Arc::make_mut(&mut chunk.sections[8]);
        for i in 0..64 {
            section.biomes.set(i, forest);
        }
        for (x, empty) in [(40, true), (20, false)] {
            game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x,
                z: 0,
            }))
            .unwrap();
            let mut scene = SceneCollisions {
                world: &game.world,
                binding: game.collision,
                subject: None,
            };
            assert_eq!(no_collision_empty(&mut scene, bounds), empty);
            assert_eq!(scene.cells_without_collision(bounds), empty);
            assert_eq!(game.world.is_air(game.world.block(320, 64, 0)), empty);
            assert_eq!(game.world.loaded(320, 0), !empty);
            assert_eq!(game.precipitation(320, 64, 0), (!empty).then_some(false));
            assert_eq!(
                game.biome_at([320.5, 64.0, 0.5]),
                if empty {
                    "minecraft:plains"
                } else {
                    "minecraft:forest"
                }
            );
            let particles = horizon_client::particles::ParticleLevel {
                world: &game.world,
                facts: game.res.facts(),
                collision: game.collision,
                player: None,
                cached_chunk: std::cell::Cell::new(None),
            };
            assert_eq!(game.world.is_air(particles.block(320, 64, 0)), empty);
            assert_eq!(game.world.set(320, 64, 0, game.world.air).is_err(), empty);
        }
    });

    if let Ok(dir) = std::env::var("HORIZON_CHUNK_STORAGE_FIXTURE") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ops.txt"), op_lines.join("\n") + "\n").unwrap();
        std::fs::write(dir.join("rust.txt"), state_lines.join("\n") + "\n").unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn forgetting_and_closing_remote_columns_clear_their_data() {
    with_game(|game| {
        for x in 0..2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, 0));
            game.world
                .block_entities
                .insert((x * 16, 64, 0), BlockEntity::Chest(vec![]));
        }
        // A same-position resend replaces the data without removing the column.
        game.streaming
            .replace_remote(&mut game.world, Chunk::empty(0, 0));
        assert_eq!(game.world.chunks.len(), 2);
        assert!(game.world.chunks.contains_key(&(0, 0)));
        assert!(game.streaming.is_lit(0, 0));
        let mut forgotten = [(0, 0)].into_iter().collect();
        game.forget_remote_columns(&mut forgotten, true);
        assert!(!game.world.chunks.contains_key(&(0, 0)));
        assert!(!game.world.block_entities.contains_key(&(0, 64, 0)));
        assert!(!game.streaming.is_lit(0, 0));
        assert!(game.world.chunks.contains_key(&(1, 0)));
        game.forget_remote_columns(&mut [(0, 0)].into_iter().collect(), true);
        for x in [7, 13] {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, 0));
            game.world
                .block_entities
                .insert((x * 16, 64, 0), BlockEntity::Chest(vec![]));
        }
        // Out-of-range drop around (15, 0) at radius 10.
        game.drop_remote_chunks_out_of_range((15, 0), 10);
        assert!(!game.world.chunks.contains_key(&(1, 0)));
        assert!(game.world.chunks.contains_key(&(7, 0)));
        assert!(game.world.chunks.contains_key(&(13, 0)));
        // Cache-radius packet: shrinking to 2 keeps radius 5 around (15, 0).
        game.drop_remote_chunks_out_of_range((15, 0), 2);
        assert!(!game.world.chunks.contains_key(&(7, 0)));
        assert!(game.world.chunks.contains_key(&(13, 0)));
        assert!(!game.world.block_entities.contains_key(&(7 * 16, 64, 0)));
        // A later forget for an evicted column is harmless.
        game.forget_remote_columns(&mut [(7, 0)].into_iter().collect(), true);
        game.forget_all_remote_columns();
        assert!(game.world.chunks.is_empty());
        assert!(game.world.block_entities.is_empty());
    });
}

/// The client chunk seam (game/network/remote_chunks.rs) across every free
/// route, as the freed set each route returns: a forget packet, an
/// out-of-range storage drop, a radius-shrink drop (a cache-radius
/// packet) and the client level going. One freed
/// entry per column, in the order the routes free them, and a repeat
/// forget for an already-freed column frees nothing: adopting a column
/// is a chunk packet's doing (`remote_chunk`), not the streaming
/// level's.
#[test]
#[ignore = "daily"]
fn every_free_route_returns_the_columns_it_freed_once() {
    with_game(|game| {
        for x in [0, 1] {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, 0));
        }
        // A forget packet frees its column once; the same forget again,
        // for a column already freed, frees nothing.
        let mut gone = [(0, 0)].into_iter().collect();
        assert_eq!(game.forget_remote_columns(&mut gone, true), [(0, 0)]);
        let mut gone = [(0, 0)].into_iter().collect();
        assert!(game.forget_remote_columns(&mut gone, true).is_empty());
        for x in [7, 13] {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, 0));
        }
        // The centre move to (15, 0) at radius 10 frees (1, 0) only.
        assert_eq!(game.drop_remote_chunks_out_of_range((15, 0), 10), [(1, 0)]);
        // Shrinking the radius to 2 frees (7, 0) only.
        assert_eq!(game.drop_remote_chunks_out_of_range((15, 0), 2), [(7, 0)]);
        // The client level going frees what is left.
        assert_eq!(game.forget_all_remote_columns(), [(13, 0)]);
        assert!(game.world.chunks.is_empty());
        assert!(game.world.block_entities.is_empty());
    });
}

/// The seam sits at the packet level: streaming adopting, replacing or
/// re-sending a column keeps it resident — a re-sent position loads
/// again (`remote_chunk`), never an unload and a load — so a forget
/// returns exactly it.
#[test]
#[ignore = "daily"]
fn streaming_adoption_and_resend_stay_resident_until_the_forget() {
    with_game(|game| {
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        // A re-send of a resident, lit column takes replace_remote.
        game.streaming
            .replace_remote(&mut game.world, Chunk::empty(0, 0));
        assert!(game.world.chunks.contains_key(&(0, 0)));
        let mut gone = [(0, 0)].into_iter().collect();
        assert_eq!(game.forget_remote_columns(&mut gone, true), [(0, 0)]);
    });
}

#[test]
#[ignore = "daily"]
fn joining_a_server_empties_the_off_hand_too() {
    // ClientPacketListener.handleLogin makes a new LocalPlayer, whose whole Inventory is
    // empty: a server that never sends slot 45 must not leave the last server's item.
    use crate::game::{
        Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
    };
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let (first, _first_server) = Pipe::pair();
    game.connect_local(first, "HopTest").unwrap();
    let stack = || Some(ItemStack::new("minecraft:shield", 1));
    game.inventory[0] = stack();
    game.armor[0] = stack();
    game.offhand = stack();
    let (second, _second_server) = Pipe::pair();
    game.connect_local(second, "HopTest").unwrap();
    assert!(game.inventory[0].is_none() && game.armor[0].is_none());
    assert!(game.offhand.is_none());
}

#[test]
fn the_chunk_storage_takes_any_radius_and_centre_a_server_sends() {
    use super::in_storage_range;
    // Vanilla's storage: radius at least 2, plus 3, each way from the centre.
    assert!(in_storage_range(10, (0, 0), 13, -13));
    assert!(!in_storage_range(10, (0, 0), 14, 0));
    assert!(in_storage_range(-5, (100, 100), 105, 95));
    assert!(!in_storage_range(0, (100, 100), 106, 100));
    // Out of i32's range, as a server may send: no overflow, and the sums a wrap got wrong.
    assert!(in_storage_range(i32::MAX, (0, 0), i32::MAX, i32::MIN + 1));
    assert!(!in_storage_range(10, (i32::MIN, 0), i32::MAX, 0));
    assert!(in_storage_range(
        10,
        (i32::MIN, i32::MAX),
        i32::MIN + 13,
        i32::MAX - 13
    ));
}

use super::{
    boat_interact_passes, chat_after_event, client_has_level, hold_server_fire,
    item_frame_interact_passes, keep_client_state, open_hash_order, remote_object_swings,
    remote_use_swings, shape_meets, snap_target, synced_local_use,
};

#[test]
#[ignore = "daily"]
fn tracking_emitters_follow_the_packet_target() {
    use crate::game::{
        Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
        totem::TOTEM_EVENT,
    };
    use horizon_client::{particles::ParticleType, pose::Pose};

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let (client, _server) = Pipe::pair();
    game.connect_local(client, "EmitterTest").unwrap();
    game.remote.as_mut().unwrap().entity_id = 7;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0)).unwrap());
    game.particles.seed_randoms(42, 43, 44);

    let check = |game: &Game<'_>, ty, feet: [f64; 3], height: f32| {
        let mut seen = false;
        for (options, at, velocity) in game.particles.requested.as_ref().unwrap() {
            if options.ty != ty {
                continue;
            }
            seen = true;
            let y = feet[1] + f64::from(height) * (0.5 + (velocity[1] - 0.2) / 4.0);
            assert!((at[0] - feet[0]).abs() <= f64::from(0.6_f32) / 4.0);
            assert!(
                (at[1] - y).abs() < 1e-10,
                "{ty:?} at {at:?}, expected y {y}"
            );
            assert!((at[2] - feet[2]).abs() <= f64::from(0.6_f32) / 4.0);
        }
        assert!(seen, "no {ty:?} emissions");
    };
    let types = [
        ParticleType::Crit,
        ParticleType::EnchantedHit,
        ParticleType::TotemOfUndying,
    ];
    let target = 40;
    let start = [5.0, 64.0, 7.0];
    game.spawn_entity(
        target,
        u128::from(target as u32),
        "minecraft:player",
        start,
        [0.0; 3],
    );
    game.particles.requested = Some(Vec::new());
    for action in [1, 2] {
        game.handle_packet(C::Animate(play::Animate { id: target, action }))
            .unwrap();
    }
    game.handle_packet(C::EntityEvent(play::EntityEvent {
        id: target,
        event: TOTEM_EVENT,
    }))
    .unwrap();
    for ty in types {
        check(&game, ty, start, 1.8);
    }

    let moved = [15.0, 65.0, -2.0];
    game.particles.requested = Some(Vec::new());
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: target,
        values: vec![(6, serializer::POSE, Value::Id(Pose::Crouching.id()))],
    }))
    .unwrap();
    game.handle_packet(C::EntityPositionSync(play::EntityPositionSync {
        id: target,
        path: play::PositionPath::Linear(moved),
        yaw: 0.0,
        pitch: 0.0,
        head_yaw: 0.0,
        on_ground: true,
    }))
    .unwrap();
    for _ in 0..4 {
        game.tick_remote_entities(true);
    }
    game.tick_particles();
    for ty in types {
        check(&game, ty, moved, 1.5);
    }

    // The old entity moved again before unpairing. Re-pairing its id before
    // the next particle tick keeps emitting at the old entity's final body.
    game.particles.requested = Some(Vec::new());
    let last = [18.0, 65.0, -2.0];
    game.mob_index
        .get_mut(&mut game.mobs, target as u32)
        .unwrap()
        .position = Vec3::new(last[0], last[1], last[2]);
    game.handle_packet(C::RemoveEntities(play::RemoveEntities {
        ids: vec![target],
    }))
    .unwrap();
    game.spawn_entity(
        target,
        u128::from(target as u32),
        "minecraft:player",
        [28.0, 67.0, 1.0],
        [0.0; 3],
    );
    game.tick_particles();
    for ty in types {
        check(&game, ty, last, 1.5);
    }

    game.particles.clear();
    game.particles.requested = Some(Vec::new());
    game.handle_packet(C::EntityEvent(play::EntityEvent {
        id: 7,
        event: TOTEM_EVENT,
    }))
    .unwrap();
    check(&game, ParticleType::TotemOfUndying, [0.0, 64.0, 0.0], 1.8);
    game.particles.requested = Some(Vec::new());
    let player = game.player.as_mut().unwrap();
    player.position = Vec3::new(-4.0, 68.0, 8.0);
    player.set_pose(Pose::Swimming).unwrap();
    game.tick_particles();
    check(&game, ParticleType::TotemOfUndying, [-4.0, 68.0, 8.0], 0.6);
}

/// The vanilla 26.3 client's ServerboundContainerClickPacket for a shift-click from hotbar slot 37
/// into slot 10 listed 37 first (wire stream harness, `inventory`). The key 0 always leads.
#[test]
fn changed_slots_go_out_in_the_order_vanilla_s_hash_map_iterates() {
    assert_eq!(open_hash_order(&[10, 37]), [37, 10]);
    assert_eq!(open_hash_order(&[0, 1, 2, 36, 44])[0], 0);
    // Past 24 keys the table grows; every key is still listed once.
    let all: Vec<i16> = (0..46).collect();
    let mut out = open_hash_order(&all);
    out.sort_unstable();
    assert_eq!(out, all);
}

#[test]
fn typed_chat_is_sent_as_the_client_chat_event_leaves_it() {
    assert_eq!(chat_after_event("hello", |_, _| {}), Some("hello".into()));
    assert_eq!(
        chat_after_event("hello", |m, _| m.push_str(" world")),
        Some("hello world".into())
    );
    assert_eq!(chat_after_event("hello", |_, c| *c = true), None);
    assert_eq!(chat_after_event("hello", |m, _| m.clear()), None);
}

#[test]
#[ignore = "daily"]
fn block_alias_survival_consumption_and_client_prediction() {
    use crate::game::World;
    use horizon_client::mod_content::{ContentMod, build};
    use horizon_mod_package::content::{Block, Content, Item};
    use std::path::PathBuf;
    let base = PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let root = std::env::temp_dir().join(format!("horizon-alias-game-{}", std::process::id()));
    let mut content = Content::declared("ruby");
    content
        .declare(
            &[Block {
                id: "ruby:frame".into(),
                template: "minecraft:stone".into(),
                item: false,
                ..Default::default()
            }],
            &["empty", "filled"].map(|name| Item {
                id: format!("ruby:{name}"),
                template: "minecraft:stick".into(),
                block: Some("ruby:frame".into()),
                ..Default::default()
            }),
        )
        .unwrap();
    let mods = [ContentMod {
        id: "ruby".into(),
        content,
        jars: Vec::new(),
    }];
    let inventory =
        horizon_mod_package::enabled::EnabledMods::new([("ruby".to_owned(), mod_api::Side::Both)]);
    build(&base, std::path::Path::new(""), &mods, &root, &inventory).unwrap();
    let (registry, _) = horizon_world::level::data::load_registry_with_flags(&root).unwrap();
    crate::game::api_values::register_game_keys((0..registry.len()).map(|id| {
        registry
            .state(horizon_world::registry::BlockStateId(id as u32))
            .unwrap()
            .name
            .clone()
    }));
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.world = World::new(game.res.facts().air, 1);
    for x in -1..=1 {
        for z in -1..=1 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    game.sync_tick_chunks();
    game.set_mode_id(0);
    game.player = None;
    game.selected = 0;
    let target = game
        .pack
        .assets
        .registry
        .default_state("ruby:frame")
        .unwrap();
    for (i, name) in ["ruby:empty", "ruby:filled"].iter().enumerate() {
        let pos = [i as i32 * 2, 70, 0];
        let hit = crate::game::Hit {
            pos,
            face: [0, 1, 0],
            inside: false,
            point: [f64::from(pos[0]) + 0.5, 70.0, 0.5],
        };
        let stack = ItemStack::new(name, 2);
        assert_eq!(game.items().get(name).unwrap().block, Some(target));
        let preview = game
            .remote_can_place(&hit, &stack)
            .expect("client predicts the alias");
        assert_eq!([preview.0.x, preview.0.y, preview.0.z], pos);
        assert_eq!(
            game.world.block(pos[0], pos[1], pos[2]),
            game.res.facts().air,
            "prediction is dry"
        );
        *game.held_mut() = Some(stack);
        assert!(game.use_hand(Some(&hit)).unwrap());
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), target);
        let held = game.held().unwrap();
        assert_eq!((&*held.item, held.count), (*name, 1));
    }
    let blocked = crate::game::Hit {
        pos: [0, 70, 0],
        face: [0, 1, 0],
        inside: false,
        point: [0.5, 71.0, 0.5],
    };
    game.set_mode_id(2);
    let before = game.held().cloned();
    game.use_hand(Some(&blocked)).unwrap();
    assert_eq!(
        game.held(),
        before.as_ref(),
        "adventure refusal keeps the alias stack"
    );
    drop(game);
    std::fs::remove_dir_all(root).unwrap();
}

use horizon_client::{
    containers::{Beacon, BlockEntity},
    items::ItemStack,
};
use horizon_core::nbt::Tag;

/// #12040: a server's client moves at the speed the server's attributes give it, never its
/// effects' own. Vanilla's server removes a Speed that runs out in ServerPlayer.doTick, after
/// the tick's sendDirtyEntityData: ClientboundRemoveMobEffectPacket goes out at once and the
/// movement speed without the effect's modifier a tick later, so for that tick the client still
/// runs fast (a potion drunk starts the same way). A client a tick off is what GrimAC's
/// Simulation flagged.
#[test]
#[ignore = "daily"]
fn a_servers_client_takes_its_speed_from_the_attributes_not_the_effect() {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_protocol::packets::play::{
        AttributeModifier, AttributeSnapshot, RemoveMobEffect, UpdateAttributes, UpdateMobEffect,
    };
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.init_remote_for_replay().unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    let me = game.remote.as_ref().unwrap().entity_id;
    let speed = game.remote_effect_network_id("speed").unwrap();
    let attribute = {
        let p = game.player.as_ref().unwrap();
        let key = p.attributes.key("minecraft:movement_speed").unwrap();
        key.attribute().registry_id()
    };
    // Player.createAttributes: 0.1F.
    let walking = f64::from(0.1f32);
    // Speed II: 0.2 (a float) a level, multiplying the total.
    let amount = f64::from(0.2f32) * 2.0;
    let attributes = |sped: bool| {
        C::UpdateAttributes(UpdateAttributes {
            id: me,
            values: vec![AttributeSnapshot {
                attribute,
                base: walking,
                modifiers: sped
                    .then(|| AttributeModifier {
                        id: "minecraft:effect.speed".into(),
                        amount,
                        operation: 2,
                    })
                    .into_iter()
                    .collect(),
            }],
        })
    };
    // Each step: the packets of one server tick, then a client tick.
    let mut step = |packets: Vec<C>| {
        for packet in packets {
            game.handle_packet(packet).unwrap();
        }
        game.tick_client_effects();
        game.player
            .as_mut()
            .unwrap()
            .attribute("minecraft:movement_speed")
            .unwrap()
    };
    let effect = C::UpdateMobEffect(UpdateMobEffect {
        id: me,
        effect: speed,
        amplifier: 1,
        duration: 60,
        flags: 2 | 4,
    });
    let fast = walking * (1.0 + amount);
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let seen = [
        step(vec![effect]),
        step(vec![attributes(true)]),
        step(Vec::new()),
        step(vec![C::RemoveMobEffect(RemoveMobEffect {
            id: me,
            effect: speed,
        })]),
        step(vec![attributes(false)]),
    ];
    let expected = [walking, fast, fast, fast, walking];
    assert!(
        seen.iter().zip(expected).all(|(&s, e)| close(s, e)),
        "speed on each tick: {seen:?}, vanilla's client: {expected:?}"
    );
}

/// `ItemFrame.interact`, `AbstractBoat.interact`, and `Minecart.interact`:
/// interactions that pass leave the click to the held item without swinging;
/// vehicle boarding answers CONSUME and ends the click without a predicted swing (#9120).
#[test]
fn object_interactions_pass_and_swing_vanilla() {
    // ItemFrame: fixed frame or empty frame + empty hand passes.
    assert!(item_frame_interact_passes(true, true, true));
    assert!(item_frame_interact_passes(true, false, false));
    assert!(item_frame_interact_passes(false, false, false));
    // ItemFrame: inserting or rotating item does not pass.
    assert!(!item_frame_interact_passes(false, true, false)); // rotates
    assert!(!item_frame_interact_passes(false, false, true)); // inserts
    assert!(!item_frame_interact_passes(false, true, true)); // rotates

    // Boat: sneaking or out of control passes.
    assert!(boat_interact_passes(false, true, false, true)); // sneaking
    assert!(boat_interact_passes(false, false, true, true)); // out of control
    // Boat: the client answers SUCCESS, room or not (startRiding is the server's).
    assert!(!boat_interact_passes(false, false, false, true));
    assert!(!boat_interact_passes(false, false, false, false));

    // Chest boat: sneaking opens the chest; boarding answers SUCCESS.
    assert!(!boat_interact_passes(true, true, false, true)); // opens chest
    assert!(!boat_interact_passes(true, false, false, false)); // boards (client)
    // Chest boat out of control: passes with room, else opens the chest.
    assert!(boat_interact_passes(true, false, true, true));
    assert!(!boat_interact_passes(true, false, true, false));

    // Swings: boarding a rideable cart answers CONSUME (no swing).
    assert!(!remote_object_swings(None, true));
    // Swings: other object interactions, a boat's boarding too, answer SUCCESS.
    assert!(remote_object_swings(None, false));
    // Interaction entities honor response.
    assert!(remote_object_swings(Some(true), false));
    assert!(!remote_object_swings(Some(false), false));
}

/// A mod's pre-filled chat opens only over the world, with its text
/// typed in and nothing sent.
#[test]
#[ignore = "daily"]
fn mod_open_chat_fills_the_box_only_over_the_world() {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};

    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!("no menu handoff"),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();

    // No player: the title screen.
    game.player = None;
    assert!(game.open_chat("/tp ").is_err());
    assert!(game.ui.chat_screen.is_none());
    game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
    game.screen = Screen::Paused;
    assert!(game.open_chat("/tp ").is_err());
    assert!(game.ui.chat_screen.is_none());
    game.screen = Screen::Playing;
    assert!(game.open_chat("/tp ").is_ok());
    assert!(game.screen == Screen::Chat);
    assert_eq!(game.ui.chat_screen.as_ref().unwrap().input.value, "/tp ");
    // The chat is a screen too: a second call doesn't replace what's typed.
    assert!(game.open_chat("hello").is_err());
    assert_eq!(game.ui.chat_screen.as_ref().unwrap().input.value, "/tp ");
}

/// `MultiPlayerGameMode.setLocalMode` changes the mode and the abilities, never the ride: a
/// client that becomes a spectator stays seated until the server empties the seat
/// (`ServerPlayer.setGameMode`'s `stopRiding`, then `SetPassengers`).
#[test]
#[ignore = "daily"]
fn a_client_made_a_spectator_keeps_its_seat() {
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "SeatModeTest").unwrap();
        game.remote.as_mut().unwrap().entity_id = 7;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        for (id, kind) in [
            (40, "minecraft:oak_boat"),
            (41, "minecraft:minecart"),
            (42, "minecraft:item_display"),
        ] {
            game.spawn_entity(id, id as u128, kind, [0.5, 64.0, 0.5], [0.0; 3]);
            let seat = |game: &mut Game<'_>, passengers| {
                game.handle_packet(C::SetPassengers(play::SetPassengers {
                    vehicle: id,
                    passengers,
                }))
                .unwrap();
            };
            let mode = |game: &mut Game<'_>, param| {
                game.handle_packet(C::GameEvent(play::GameEvent { event: 3, param }))
                    .unwrap();
            };
            seat(game, vec![7]);
            assert_eq!(game.riding, Some(id as u32), "{kind}");
            mode(game, 3.0);
            assert!(game.spectator());
            assert_eq!(game.riding, Some(id as u32), "still on its {kind}");
            seat(game, Vec::new());
            assert_eq!(game.riding, None, "the server emptied the {kind}");
            mode(game, 0.0);
        }
    });
}

/// The packet riding graph must retain invisible intermediary entities. A custom
/// sit plugin can use an area-effect cloud, whose server position stops updating
/// while it rides a player, with a player or marker stand as its own passenger.
#[test]
#[ignore = "daily"]
fn plugin_player_stack_follows_network_moves_and_local_carriers() {
    use super::super::Game;
    use horizon_client::sprint::Keys;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::Client,
    );
    let (client, _server) = Pipe::pair();
    game.connect_local(client, "SeatTest").unwrap();
    game.remote.as_mut().unwrap().entity_id = 7;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
    game.spawn_entity(40, 40, "minecraft:player", [2.0, 64.0, 3.0], [0.0; 3]);
    game.spawn_entity(41, 41, "minecraft:player", [0.0, 64.0, 0.0], [0.0; 3]);
    game.spawn_entity(42, 42, "minecraft:area_effect_cloud", [0.0; 3], [0.0; 3]);
    let set = |g: &mut Game<'_>, vehicle, passengers: Vec<i32>| {
        g.handle_packet(C::SetPassengers(play::SetPassengers {
            vehicle,
            passengers,
        }))
        .unwrap();
    };
    set(&mut game, 40, vec![42]);
    set(&mut game, 42, vec![7, 41]);
    let close = |at: Vec3, x: f64, y: f64, z: f64| {
        assert!(
            (at.x - x).abs() < 1e-5 && (at.y - y).abs() < 1e-5 && (at.z - z).abs() < 1e-5,
            "position {at:?}, expected [{x}, {y}, {z}]"
        );
    };
    assert!(game.remote_ride(Keys::default(), 0).unwrap());
    close(game.player.as_ref().unwrap().position, 2.0, 65.7, 3.0);
    close(
        game.mobs.iter().find(|m| m.id == 41).unwrap().position,
        2.0,
        65.7,
        3.0,
    );
    game.handle_packet(C::EntityPositionSync(play::EntityPositionSync {
        id: 40,
        path: play::PositionPath::Linear([12.0, 67.0, -4.0]),
        yaw: 45.0,
        pitch: 0.0,
        head_yaw: 45.0,
        on_ground: true,
    }))
    .unwrap();
    for _ in 0..4 {
        game.tick_remote_entities(true);
        game.remote_ride(Keys::default(), 0).unwrap();
    }
    close(game.player.as_ref().unwrap().position, 12.0, 68.7, -4.0);
    close(
        game.mobs.iter().find(|m| m.id == 41).unwrap().position,
        12.0,
        68.7,
        -4.0,
    );
    // The intermediary's packet position must remain unchanged for relative decoding.
    assert_eq!(
        game.remote.as_ref().unwrap().tracked(42).unwrap().1,
        [0.0; 3]
    );
    // A remote player riding the local player must follow our own movement too.
    set(&mut game, 42, vec![41]);
    set(&mut game, 7, vec![42]);
    game.player.as_mut().unwrap().position = Vec3::new(20.0, 70.0, 25.0);
    game.position_riders();
    close(
        game.mobs.iter().find(|m| m.id == 41).unwrap().position,
        20.0,
        71.7,
        25.0,
    );
    // A direct stack has no intermediary's 0.5-height offset.
    set(&mut game, 40, vec![7, 41]);
    game.remote_ride(Keys::default(), 0).unwrap();
    close(game.player.as_ref().unwrap().position, 12.0, 68.2, -4.0);
    close(
        game.mobs.iter().find(|m| m.id == 41).unwrap().position,
        12.0,
        68.2,
        -4.0,
    );
    // Removing the carrier detaches passengers even without a final empty packet.
    game.remove_entity(40);
    assert_eq!(game.riding, None);
    assert_eq!(
        game.mobs.iter().find(|m| m.id == 41).unwrap().extra.mount,
        None
    );
}

/// `Entity.isColliding` and the snap `ClientLevel.syncBlockState` makes: a
/// block the server puts back where the player stands sends it to the
/// position the prediction remembered, and a block that comes back clear of
/// the player, an empty one, or one the player has been teleported since
/// leaves it where it is.
#[test]
fn a_block_the_server_puts_back_snaps_the_player_out_of_it() {
    use horizon_core::geometry::{Aabb, VoxelShape};
    // A player standing in block (0, 64, 0): 0.6 wide, 1.8 tall.
    let player = Aabb::new(Vec3::new(0.2, 64.0, 0.2), Vec3::new(0.8, 65.8, 0.8));
    let cube = VoxelShape::block();
    assert!(
        shape_meets(&cube, [0, 64, 0], player),
        "the block the player is standing in"
    );
    assert!(!shape_meets(&cube, [0, 66, 0], player), "above its head");
    assert!(
        !shape_meets(&cube, [1, 64, 0], player),
        "the block beside it"
    );
    assert!(!shape_meets(&VoxelShape::empty(), [0, 64, 0], player));

    // The snap itself: the remembered position, unless a teleport came after
    // the prediction (`lastTeleportSequence < sequence`).
    let at = [0.5, 64.0, 0.5];
    assert_eq!(snap_target(at, -1, 3, true), Some(at));
    assert_eq!(snap_target(at, -1, 3, false), None, "a block it clears");
    assert_eq!(snap_target(at, 3, 3, true), None, "teleported at 3");
    assert_eq!(
        snap_target(at, 2, 3, true),
        Some(at),
        "teleported before it"
    );
}

/// `MultiPlayerGameMode.useItem`'s `shouldSwing`: the SUCCESS answers
/// swing, CONSUME's do not (#6425).
#[test]
fn a_thrown_item_swinging_on_a_server_and_a_charge_not() {
    let stack = |id: &str| ItemStack::new(id, 1);
    // SUCCESS: the throwables, a bucket, a boat, a bundle, a book, a map.
    for id in [
        "minecraft:ender_pearl",
        "minecraft:splash_potion",
        "minecraft:wind_charge",
        "minecraft:snowball",
        "minecraft:experience_bottle",
        "minecraft:bucket",
        "minecraft:oak_boat",
        "minecraft:bundle",
        "minecraft:writable_book",
        "minecraft:map",
    ] {
        assert!(remote_use_swings(&stack(id), false), "{id} swings");
    }
    // CONSUME: the charges and startUsingInstantly's uses, a drinkable
    // potion among them (`consumable` set).
    for id in [
        "minecraft:bow",
        "minecraft:crossbow",
        "minecraft:trident",
        "minecraft:spyglass",
        "minecraft:goat_horn",
        "minecraft:ender_eye",
    ] {
        assert!(!remote_use_swings(&stack(id), false), "{id} does not swing");
    }
    // The kinetic weapons charge like a trident.
    assert!(!remote_use_swings(&stack("minecraft:iron_spear"), false));
    // A consumable (food, a drink) starts its use without a swing.
    assert!(!remote_use_swings(&stack("minecraft:apple"), true));
}

/// Minecraft.tick: CLIENT_TICK_END only while a level exists. None before
/// the first Login (configuration has finished, the server has not placed
/// the player yet), and none from StartConfiguration until the next Login.
#[test]
fn tick_ends_need_the_level_the_login_makes() {
    assert!(!client_has_level(false, None), "joined, waiting for Login");
    assert!(client_has_level(true, None), "after Login");
    assert!(!client_has_level(true, Some(40)), "reconfiguring");
}

/// #12148: a proxy moves the player to its next server. The last server's
/// columns stay until the next Login, but Reconfigured already put in the
/// next server's biome table, shorter when only the last server had a
/// biome the game lacks: the columns hold an id past it ("the len is 67
/// but the index is 67"). Vanilla's clearClientLevel leaves no player, so
/// getSituationalMusic is MENU, and ServerReconfigScreen (no
/// LevelLoadingScreen) lets MusicManager.tick start it.
#[test]
#[ignore = "daily"]
fn a_reconfiguring_client_plays_menu_music_and_never_indexes_past_the_biomes() {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::music::Music;
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.init_remote_for_replay().unwrap();
    // The last server's column at the origin: its extra biome came after
    // the built-in ones, one past the table the next server leaves.
    let stale = world_biomes!(game).list.len() as u16;
    let mut column = Chunk::empty(0, 0);
    // Quart 16 above the column's bottom at -64: block y 0.
    column.set_biome_cell(0, 16, 0, stale);
    game.world.chunks.insert((0, 0), Arc::new(column));
    assert_eq!(game.biome_at([0.0; 3]), "minecraft:plains");
    assert_eq!(
        game.biome_name_at(Vec3::new(0.5, 0.5, 0.5)).as_deref(),
        Some("minecraft:plains")
    );

    // StartConfiguration after a Login: no player, ServerReconfigScreen.
    let ticks = game.ticks;
    let r = game.remote.as_mut().unwrap();
    r.logged_in = true;
    r.reconfiguring = Some(ticks);
    game.player = None;
    assert_eq!(game.situational_music().0, Some(Music::menu()));
    // The silent output stands in for a loaded one: an engine that is not loaded starts nothing,
    // and the manager keeps no track that did not start.
    game.audio.engine.loaded = true;
    // A new manager waits its first 100 ticks, then starts the menu track.
    let menu = (0..=100).any(|_| {
        game.tick_music();
        game.music.current(&game.audio.engine) == Some("minecraft:music.menu")
    });
    assert!(menu, "the menu music starts under ServerReconfigScreen");

    // With a level again the camera probe reads that column: plains' music.
    game.remote.as_mut().unwrap().reconfiguring = None;
    let (music, _) = game.situational_music();
    assert!(music.is_some_and(|m| m != Music::menu()));
}

/// #16040: a standalone replay has no configuration phase, so its registries come from the
/// local resources. Once the recording's Login enters the dimension the Overworld's clock is
/// resolved, and a recorded `SetTime` sets the time of day.
#[test]
#[ignore = "daily"]
fn a_standalone_replay_resolves_the_recorded_world_clock() {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.init_remote_for_replay().unwrap();
    let spawn = overworld_spawn(0, false);
    game.enter_remote_dimension(&spawn, false, horizon_client::level_loading::Reason::Other);
    let overworld = game.remote.as_ref().unwrap().default_clock;
    assert!(
        overworld.is_some(),
        "the Overworld's default clock resolves"
    );
    // The afternoon of the issue's recording: day time 9155.
    game.handle_packet(C::SetTime(play::SetTime {
        game_time: 9155,
        clocks: vec![play::ClockState {
            clock: overworld.unwrap(),
            total_ticks: 9155,
            partial_tick: 0.0,
            rate: 1.0,
        }],
    }))
    .unwrap();
    assert_eq!(game.world.day_time, 9155);
}

/// The server's on-fire flag keeps the predicted countdown (which
/// `fluid_base_tick` runs down) from ending the fire; a clear flag leaves
/// the window's own contact fire alone.
#[test]
fn the_servers_fire_flag_holds_the_burning_state_through_the_countdown() {
    let mut ticks = 1;
    for _ in 0..5 {
        ticks = hold_server_fire(ticks - 1, true);
        assert!(ticks > 0, "still burning");
    }
    assert_eq!(hold_server_fire(300, true), 300, "a longer fire is not cut");
    assert_eq!(hold_server_fire(7, false), 7, "predicted lava fire stays");
    assert_eq!(hold_server_fire(0, false), 0);
}

#[test]
fn a_beacon_update_tag_keeps_the_beam_the_client_walked() {
    let old = BlockEntity::Beacon(Box::new(Beacon {
        levels: 1,
        primary: Some("minecraft:speed".into()),
        sections: vec![(0xF9FFFE, 2)],
        checking: vec![(0xF9FFFE, 1)],
        last_check_y: 70,
        ..Default::default()
    }));
    // BeaconBlockEntity.getUpdateTag: saveCustomOnly.
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:beacon".into())),
        ("x", Tag::Int(0)),
        ("y", Tag::Int(64)),
        ("z", Tag::Int(0)),
        ("primary_effect", Tag::String("minecraft:haste".into())),
        (
            "secondary_effect",
            Tag::String("minecraft:regeneration".into()),
        ),
        ("Levels", Tag::Int(4)),
    ]);
    let (_, mut new) = horizon_client::save::decode_block_entity(&tag).unwrap();
    keep_client_state(Some(&old), &mut new);
    let BlockEntity::Beacon(b) = new else {
        panic!("not a beacon");
    };
    assert_eq!(b.sections, vec![(0xF9FFFE, 2)]);
    assert_eq!(b.checking, vec![(0xF9FFFE, 1)]);
    assert_eq!(b.last_check_y, 70);
    // The powers are the tag's; the levels stay the client's own (not read).
    assert_eq!(b.primary.as_deref(), Some("minecraft:haste"));
    assert_eq!(b.secondary.as_deref(), Some("minecraft:regeneration"));
    assert_eq!(b.levels, 1);
}

#[test]
fn the_server_stopping_the_use_lowers_the_shield() {
    // Player.disableShield's stopUsingItem: flags 0 or 2 while the
    // off-hand shield is raised (LocalPlayer.onSyncedDataUpdated →
    // stopUsingItem). stopUsingItem clears bit 0 and leaves bit 1, so a
    // main-hand stop is 0 and an off-hand stop is 2.
    let off = super::super::shield::OFFHAND_SLOT;
    assert_eq!(synced_local_use(Some((off, 12)), 0, 3, |_| true), None);
    assert_eq!(synced_local_use(Some((3, 5)), 0, 3, |_| true), None);
    assert_eq!(synced_local_use(Some((off, 12)), 2, 3, |_| true), None);
}

#[test]
fn the_server_starting_a_use_starts_it_in_that_hand() {
    let off = super::super::shield::OFFHAND_SLOT;
    assert_eq!(synced_local_use(None, 1, 4, |_| true), Some((4, 0)));
    assert_eq!(synced_local_use(None, 3, 4, |_| true), Some((off, 0)));
    // LivingEntity.startUsingItem needs an item in the hand.
    assert_eq!(synced_local_use(None, 1, 4, |_| false), None);
}

/// tooBigToInterpolate: a position sync measures from where the entity
/// is, a teleport from where its interpolation is headed.
#[test]
fn a_far_move_snaps_by_the_packets_own_measure() {
    use super::{MovePacket, Path, PosRot, SteppedInterpolation};
    let at = |x: f64| PosRot {
        position: [x, 0.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
    };
    let mut handler = SteppedInterpolation::new(3);
    // At x 0, headed for x 50.
    handler.interpolate_to(at(0.0), Some(Path::Linear([50.0, 0.0, 0.0])), None);
    let to = [100.0, 0.0, 0.0];
    assert!(MovePacket::PositionSync.snaps(&handler, at(0.0), to));
    assert!(!MovePacket::Teleport.snaps(&handler, at(0.0), to));
    assert!(!MovePacket::Move.snaps(&handler, at(0.0), to));
    // With nothing in flight, both measure from the entity.
    let idle = SteppedInterpolation::new(3);
    assert!(MovePacket::Teleport.snaps(&idle, at(0.0), to));
    assert!(!MovePacket::Teleport.snaps(&idle, at(0.0), [60.0, 0.0, 0.0]));
}

/// A far sync puts the entity there and drops the steps it was walking;
/// a rotation alone keeps the position it is headed for and turns there
/// over the update interval.
#[test]
fn a_living_entitys_move_snaps_or_steps() {
    use super::{MovePacket, Path, PosRot, SteppedInterpolation, stepped_move};
    let at = |x: f64, yaw: f32| PosRot {
        position: [x, 0.0, 0.0],
        yaw,
        pitch: 0.0,
    };
    let mut handler = SteppedInterpolation::new(3);
    // Walking to x 5 when the far sync comes.
    handler.interpolate_to(at(0.0, 0.0), Some(Path::Linear([5.0, 0.0, 0.0])), None);
    assert!(handler.active());
    let far = [100.0, 0.0, 0.0];
    let snap = stepped_move(
        &mut handler,
        MovePacket::PositionSync,
        at(0.0, 0.0),
        far,
        Some(Path::Linear(far)),
        Some((90.0, 0.0)),
    );
    assert_eq!(snap, Some(at(100.0, 90.0)));
    assert!(!handler.active());
    assert_eq!(handler.interpolate(1.0), None, "no step back toward x 5");
    // A rotation-only move packet.
    let turn = stepped_move(
        &mut handler,
        MovePacket::Move,
        at(100.0, 90.0),
        far,
        None,
        Some((180.0, 0.0)),
    );
    assert_eq!(turn, None);
    let steps: Vec<_> = std::iter::from_fn(|| handler.interpolate(1.0)).collect();
    assert_eq!(
        steps.iter().map(|s| s.yaw).collect::<Vec<_>>(),
        [120.0, 150.0, 180.0]
    );
    assert!(steps.iter().all(|s| s.position == far));
}

#[test]
fn matching_flags_leave_a_running_use_alone() {
    assert_eq!(synced_local_use(Some((2, 7)), 1, 2, |_| true), Some((2, 7)));
    assert_eq!(synced_local_use(None, 0, 2, |_| true), None);
}

/// `ChatType.Bound.decorate` and `decorateNarration`: a private message
/// shows as "Steve whispers to you: hi" and is narrated "Steve says hi";
/// a chat type the registry lacks is `minecraft:chat`'s.
#[test]
fn chat_is_narrated_with_its_chat_types_narration_decoration() {
    use super::{Decoration, chat_type_decorate, play};
    use horizon_core::nbt::{JavaString, parse_snbt};
    use serde_json::json;
    let bound = play::ChatTypeBound {
        chat_type: play::ChatTypeHolder::Registry(0),
        name: Tag::String(JavaString::from("Steve")),
        target: None,
    };
    let content = json!("hi");
    let (incoming, _) = parse_snbt(
        r#"{chat:{translation_key:"commands.message.display.incoming",parameters:["sender","content"],style:{color:"gray",italic:1b,text:"PREFIX",extra:["suffix"]}},narration:{translation_key:"chat.type.text.narrate",parameters:["sender","content"],style:{text:"ignored",extra:["ignored"]}}}"#,
    )
    .unwrap();
    let chat = chat_type_decorate(Some(&incoming), Decoration::Chat, &bound, &content);
    assert_eq!(chat["translate"], "commands.message.display.incoming");
    assert_eq!(chat["color"], "gray");
    assert_eq!(chat["italic"], true);
    assert!(chat.get("text").is_none() && chat.get("extra").is_none());
    assert_eq!(chat["with"], json!(["Steve", "hi"]));
    assert_eq!(
        chat_type_decorate(Some(&incoming), Decoration::Narration, &bound, &content),
        json!({"translate": "chat.type.text.narrate", "with": ["Steve", "hi"]})
    );
    assert_eq!(
        chat_type_decorate(None, Decoration::Narration, &bound, &content),
        json!({"translate": "chat.type.text.narrate", "with": ["Steve", "hi"]})
    );
    assert_eq!(
        chat_type_decorate(None, Decoration::Chat, &bound, &content)["translate"],
        "chat.type.text"
    );

    let inline = play::InlineChatType {
        chat: play::ChatTypeDecoration {
            translation_key: "commands.message.display.incoming".into(),
            parameters: vec![0, 2],
            style: Tag::Compound(
                [(
                    JavaString::from("color"),
                    Tag::String(JavaString::from("gray")),
                )]
                .into_iter()
                .collect(),
            ),
        },
        narration: play::ChatTypeDecoration {
            translation_key: "chat.type.text.narrate".into(),
            parameters: vec![0, 2],
            style: Tag::Compound(Default::default()),
        },
    };
    let inline_bound = play::ChatTypeBound {
        chat_type: play::ChatTypeHolder::Direct(inline.clone()),
        name: Tag::String(JavaString::from("Steve")),
        target: None,
    };
    let inline_tag = inline.to_tag();
    let inline_chat =
        chat_type_decorate(Some(&inline_tag), Decoration::Chat, &inline_bound, &content);
    assert_eq!(
        inline_chat["translate"],
        "commands.message.display.incoming"
    );
    assert_eq!(inline_chat["color"], "gray");
    assert_eq!(inline_chat["with"], json!(["Steve", "hi"]));
}

/// `Services.canValidateProfileKeys()` reads the PROFILE_KEY
/// (player-certificate) set alone: a settled answer carrying only
/// profile-property keys settles skin verification but validates no chat
/// profile key.
#[test]
fn property_keys_alone_do_not_make_profile_keys_validatable() {
    use horizon_protocol::rsa::RsaPublicKey;
    use horizon_server_files::profiles::ServicesKeySets;
    let key = RsaPublicKey {
        modulus: vec![0xff; 128],
        exponent: vec![1, 0, 1],
    };
    let property_only = ServicesKeySets {
        profile_property: vec![key.clone()],
        player_certificate: Vec::new(),
    };
    assert_eq!(
        super::can_validate_profile_keys(&super::ServicesKeys::Ready(property_only)),
        Some(false)
    );
    let certificate_only = ServicesKeySets {
        profile_property: Vec::new(),
        player_certificate: vec![key],
    };
    assert_eq!(
        super::can_validate_profile_keys(&super::ServicesKeys::Ready(certificate_only)),
        Some(true)
    );
    assert_eq!(
        super::can_validate_profile_keys(&super::ServicesKeys::Pending),
        None
    );
    assert_eq!(
        super::can_validate_profile_keys(&super::ServicesKeys::Missing),
        Some(false)
    );
}

/// An NPC plugin lists the NPC, spawns it, and takes the entry off the list:
/// the entity keeps the skin it found; a player spawned before its entry
/// arrives takes the entry once it comes.
#[test]
fn a_player_entity_keeps_the_skin_its_entry_gave() {
    use horizon_client::skins::Textures;
    use std::collections::HashMap;
    let stored = |textures: Textures| super::StoredTextures {
        textures,
        property: None,
        verified: true,
    };
    let npc = stored(Textures {
        skin: Some("http://textures.minecraft.net/texture/npc".into()),
        signed: true,
        ..Textures::default()
    });
    let (mut listed, mut kept) = (HashMap::from([(7u128, npc.clone())]), HashMap::new());
    let mut players = HashMap::from([(2i32, 7u128), (3, 8), (4, 7)]);
    assert_eq!(
        super::skin_entries(&players, &listed, &mut kept),
        [(7, &npc.textures)]
    );
    listed.remove(&7);
    assert_eq!(
        super::skin_entries(&players, &listed, &mut kept),
        [(7, &npc.textures)]
    );
    // Player 8's entry comes after its entity.
    let late = stored(Textures {
        skin: Some("http://textures.minecraft.net/texture/late".into()),
        ..npc.textures.clone()
    });
    listed.insert(8, late.clone());
    let mut entries = super::skin_entries(&players, &listed, &mut kept);
    entries.sort_by_key(|(u, _)| *u);
    assert_eq!(entries, [(7, &npc.textures), (8, &late.textures)]);
    // Both NPCs with UUID 7 use its new list entry while present, then
    // share one retained answer again.
    listed.clear();
    listed.insert(7, late.clone());
    let entries = super::skin_entries(&players, &listed, &mut kept);
    assert_eq!(entries, [(7, &late.textures), (8, &late.textures)]);
    listed.clear();
    let mut entries = super::skin_entries(&players, &listed, &mut kept);
    entries.sort_by_key(|(u, _)| *u);
    assert_eq!(entries, [(7, &npc.textures), (8, &late.textures)]);
    // A removed entity forgets its profile with it.
    players.remove(&2);
    kept.remove(&2);
    players.remove(&4);
    kept.remove(&4);
    assert_eq!(super::skin_entries(&players, &listed, &mut kept).len(), 1);
}

#[test]
fn tab_publication_fingerprint_tracks_all_inputs() {
    let fingerprint = |ids: &[u128], skins, atlas| {
        (
            ids.len(),
            ids.iter().fold(0, |xor, uuid| xor ^ uuid),
            skins,
            atlas,
        )
    };
    let published = fingerprint(&[7, 8], 1, 2);
    assert_eq!(published, fingerprint(&[8, 7], 1, 2));
    assert_ne!(published, fingerprint(&[7, 9], 1, 2));
    assert_ne!(published, fingerprint(&[7, 8], 2, 2));
    assert_ne!(published, fingerprint(&[7, 8], 1, 3));
}

#[test]
fn tab_object_skin_publication_tracks_changes_and_atlas_clear() {
    let mut published = std::collections::HashMap::new();
    let mut writes = 0;
    for skin in ["skins/first", "skins/first", "skins/second"] {
        for key in ["id:7", "name:player"] {
            if super::object_skin_changed(&published, key, skin) {
                published.insert(key.to_owned(), skin.to_owned());
                writes += 1;
            }
        }
    }
    assert_eq!(writes, 4, "unchanged skins do not publish either entry");
    published.clear();
    assert!(super::object_skin_changed(
        &published,
        "id:7",
        "skins/second"
    ));
    assert!(super::object_skin_changed(
        &published,
        "name:player",
        "skins/second"
    ));
}

/// An NPC plugin's scale: a base the plugin sets, or a modifier on 1.
#[test]
fn attribute_values_add_then_multiply_as_vanilla() {
    use horizon_protocol::packets::play::{AttributeModifier, AttributeSnapshot};
    let modifier = |amount, operation| AttributeModifier {
        id: "minecraft:proof".into(),
        amount,
        operation,
    };
    let snapshot = |base, modifiers| AttributeSnapshot {
        attribute: 0,
        base,
        modifiers,
    };
    assert_eq!(super::snapshot_value(&snapshot(2.0, vec![])), 2.0);
    assert_eq!(
        super::snapshot_value(&snapshot(1.0, vec![modifier(1.0, 0)])),
        2.0
    );
    // (1 + 1) * (1 + 0.5) from the base, then * (1 + 1) of the total.
    let all = vec![modifier(1.0, 0), modifier(0.5, 1), modifier(1.0, 2)];
    assert_eq!(super::snapshot_value(&snapshot(1.0, all)), 6.0);
}

use super::Game;

/// `Entity.lookAt`: yaw 0 faces +Z, -90 faces +X; pitch -90 looks up.
#[test]
fn look_at_turns_towards_the_target() {
    let close = |(yaw, pitch): (f32, f32), want: (f32, f32)| {
        assert!(
            (yaw - want.0).abs() < 1e-3 && (pitch - want.1).abs() < 1e-3,
            "{yaw} {pitch}, want {want:?}"
        );
    };
    let at = [10.0, 64.0, -5.0];
    let off = |d: [f64; 3]| [at[0] + d[0], at[1] + d[1], at[2] + d[2]];
    close(
        super::look_at_rotation(at, off([0.0, 0.0, 3.0])),
        (0.0, 0.0),
    );
    close(
        super::look_at_rotation(at, off([3.0, 0.0, 0.0])),
        (-90.0, 0.0),
    );
    close(
        super::look_at_rotation(at, off([-3.0, 0.0, 0.0])),
        (90.0, 0.0),
    );
    close(
        super::look_at_rotation(at, off([0.0, 0.0, -3.0])),
        (-180.0, 0.0),
    );
    close(
        super::look_at_rotation(at, off([0.0, 2.0, 2.0])),
        (0.0, -45.0),
    );
    close(
        super::look_at_rotation(at, off([0.0, -4.0, 4.0])),
        (0.0, 45.0),
    );
}

/// `handleLookAt`: a named boat is looked at at its live anchor, not the
/// point the packet snapshot carries, and `Entity.lookAt` snaps `yHeadRot`,
/// `yRotO` and `xRotO` with the new turn.
#[test]
#[ignore = "daily"]
fn look_at_turns_to_a_boats_live_anchor_and_snaps_the_old_look() {
    with_client_game(|game| {
        let _connection = connect_menu_test(game);
        game.handle_packet(C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: overworld_spawn(0, false),
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [10.5, 70.0, 10.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        game.yaw = 45.0;
        game.pitch = 30.0;
        game.rope_rot_old = (45.0, 30.0);
        let kind = game.res.player_type().clone().unwrap();
        let mut model = Mob::new(0, kind, Vec3::new(10.5, 70.0, 10.5), 45.0);
        model.head_yaw = 45.0;
        model.previous_head_yaw = 33.0;
        model.head_pitch = 30.0;
        model.previous_head_pitch = 30.0;
        game.player_model = Some(model);
        // The boat sits due east of the player; the packet's point says due
        // south, where it was when the server sent the packet.
        game.boats.push(super::super::boats::Boat::new(
            9,
            "oak".into(),
            Vec3::new(13.5, 70.0, 10.5),
            0.0,
        ));
        let look_at = |game: &mut Game, anchor: i32| {
            game.handle_packet(C::PlayerLookAt(play::PlayerLookAt {
                from: 0,
                target: [10.5, 70.0, 13.5],
                entity: Some(play::LookAtEntity { id: 9, anchor }),
            }))
            .unwrap();
        };
        // Feet anchor: due east is yaw -90 at level pitch.
        look_at(game, 0);
        assert!(
            (game.yaw + 90.0).abs() < 1e-3 && game.pitch.abs() < 1e-3,
            "{} {}",
            game.yaw,
            game.pitch
        );
        assert!((game.rope_rot_old.0 + 90.0).abs() < 1e-3 && game.rope_rot_old.1.abs() < 1e-3);
        let m = game.player_model.as_ref().unwrap();
        assert!((m.yaw + 90.0).abs() < 1e-3 && (m.previous_yaw + 90.0).abs() < 1e-3);
        assert!(
            (m.head_yaw + 90.0).abs() < 1e-3
                && m.head_pitch.abs() < 1e-3
                && m.previous_head_pitch.abs() < 1e-3
        );
        assert_eq!(m.previous_head_yaw, 33.0, "lookAt does not snap yHeadRotO");

        // Eyes anchor after the boat moved due south: yaw 0, looking down
        // at the boat's eyes (0.5625 over a 3-block run).
        game.boats
            .update(0, |b| b.position = Vec3::new(10.5, 70.0, 13.5));
        look_at(game, 1);
        assert!(game.yaw.abs() < 1e-3, "{}", game.yaw);
        assert!(game.pitch < -10.0 && game.pitch > -11.0, "{}", game.pitch);

        // A thrown eye of ender is tracked outside the camera view, in
        // `end.eyes`: its live feet anchor (due east here, while the
        // packet's point says due south) applies all the same.
        game.end.add_remote_eye(11, [13.5, 70.0, 10.5], [0.0; 3]);
        game.handle_packet(C::PlayerLookAt(play::PlayerLookAt {
            from: 0,
            target: [10.5, 70.0, 13.5],
            entity: Some(play::LookAtEntity { id: 11, anchor: 0 }),
        }))
        .unwrap();
        assert!(
            (game.yaw + 90.0).abs() < 1e-3 && game.pitch.abs() < 1e-3,
            "{} {}",
            game.yaw,
            game.pitch
        );
    });
}

/// `handleMovePlayer` moves the player's pitch and the model's old pitch
/// (`xRotO`) alike: a relative change keeps the ease a tick began, each
/// end clamped on its own, and an absolute one snaps both (arismoko/horizon#3844).
#[test]
fn a_position_packet_moves_both_pitch_ends() {
    use super::position_packet_pitch as pitch;
    // The tick is laying the head down from 30 to 0; the packet turns 10.
    assert_eq!(
        (pitch(30.0, 10.0, true), pitch(0.0, 10.0, true)),
        (40.0, 10.0)
    );
    // Each end clamps on its own.
    assert_eq!(
        (pitch(80.0, 20.0, true), pitch(60.0, 20.0, true)),
        (90.0, 80.0)
    );
    // An absolute pitch ignores both ends.
    assert_eq!(
        (pitch(30.0, -45.0, false), pitch(0.0, -45.0, false)),
        (-45.0, -45.0)
    );
    assert_eq!(pitch(0.0, 120.0, false), 90.0);
}

/// The hurt sound of `ClientboundDamageEventPacket` follows its damage
/// type (`Player.getHurtSound`: the type's effects), with the codec's
/// `hurt` default for an unknown type (arismoko/horizon#4149).
#[test]
fn the_hurt_sound_follows_the_damage_events_type() {
    use super::hurt_sound_for;
    use horizon_protocol::registry::Dynamic;
    use horizon_world::damage_source::Catalog;
    let types = [
        ("minecraft:in_fire", "burning"),
        ("minecraft:drown", "drowning"),
        ("minecraft:sweet_berry_bush", "poking"),
        ("minecraft:freeze", "freezing"),
        ("minecraft:arrow", "hurt"),
    ];
    // The types the server synchronized, in registry order.
    let mut registries = Dynamic::default();
    registries.add(horizon_protocol::packets::configuration::RegistryData {
        registry: "minecraft:damage_type".into(),
        entries: types
            .iter()
            .map(
                |(id, _)| horizon_protocol::packets::configuration::RegistryEntry {
                    id: (*id).into(),
                    data: None,
                },
            )
            .collect(),
    });
    // The damage catalog: one entry per type above, each with its effects.
    let bits = |f: f32| format!("{:08x}", f.to_bits());
    let catalog = Catalog::from_json(
        &serde_json::json!({
            "data_version": i64::from(horizon_world::DATA_VERSION),
            "types": types.iter().map(|(id, effects)| serde_json::json!({
                "id": id,
                "message_id": id.trim_start_matches("minecraft:"),
                "exhaustion": bits(0.1),
                "scaling": "when_caused_by_living_non_player",
                "effects": effects,
                "death_message_type": "default",
            })).collect::<Vec<_>>(),
        }),
        &serde_json::json!({}),
    )
    .unwrap();
    for (id, (name, effects)) in types.iter().enumerate() {
        assert_eq!(
            hurt_sound_for(&registries, &catalog, id as i32),
            horizon_client::health::hurt_sound(effects),
            "{name}"
        );
    }
    // An unknown id falls back to the codec's default effects.
    assert_eq!(
        hurt_sound_for(&registries, &catalog, types.len() as i32),
        "minecraft:entity.player.hurt"
    );
    // A server-defined damage type with inline NBT effects needs no entry in
    // the client's built-in catalog.
    let mut custom = horizon_core::nbt::Compound::new();
    custom.insert("effects".into(), Tag::String("burning".into()));
    registries.add(horizon_protocol::packets::configuration::RegistryData {
        registry: "minecraft:damage_type".into(),
        entries: vec![horizon_protocol::packets::configuration::RegistryEntry {
            id: "custom:lava_splash".into(),
            data: Some(horizon_core::nbt::Tag::Compound(custom)),
        }],
    });
    assert_eq!(
        hurt_sound_for(&registries, &catalog, 0),
        "minecraft:entity.player.hurt_on_fire"
    );
}
#[test]
fn synchronized_damage_defaults_override_a_different_local_definition() {
    let local = horizon_world::damage_source::Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "types": [{"id":"demo:heat", "message_id":"heat", "exhaustion":"00000000", "scaling":"never", "effects":"burning", "death_message_type":"default"}]
    }), &serde_json::json!({})).unwrap();
    let mut registries = horizon_protocol::registry::Dynamic::default();
    registries.add(horizon_protocol::packets::configuration::RegistryData {
        registry: "minecraft:damage_type".into(),
        entries: vec![horizon_protocol::packets::configuration::RegistryEntry {
            id: "demo:heat".into(),
            data: Some(horizon_core::nbt::Tag::Compound(Default::default())),
        }],
    });
    assert_eq!(
        super::hurt_sound_for(&registries, &local, 0),
        "minecraft:entity.player.hurt"
    );
}
/// `ClientPacketListener.handleSetEntityPassengersPacket`: the vehicle
/// ejects its passengers, then each listed entity `startRiding`s it, so
/// `isVehicle` holds while the list is not empty, whatever the passenger's
/// type: a server's item display riding a player hides that player's name
/// tag like a text display does (#5666).
#[test]
fn any_tracked_passenger_makes_its_vehicle_a_vehicle() {
    use std::collections::{HashMap, HashSet};
    let tracked = |kind: &str| super::Tracked {
        kind: kind.to_owned(),
        uuid: 0,
        position: [0.0, 64.0, 0.0],
        codec_base: [0.0, 64.0, 0.0],
        silent: false,
        spawn_data: 0,
        vehicle: None,
        pose: mod_api::Pose::Standing,
        size_answer: None,
        tick_count: 0,
    };
    let mut entities = HashMap::from([
        (42, tracked("minecraft:player")),
        (43, tracked("minecraft:player")),
        (9, tracked("minecraft:item_display")),
        (10, tracked("minecraft:block_display")),
    ]);
    let vehicles = |e: &HashMap<i32, super::Tracked>| -> HashSet<u32> {
        e.values().filter_map(|t| t.vehicle).collect()
    };
    super::seat_passengers(&mut entities, 42, &[9, 10], &[]);
    assert_eq!(vehicles(&entities), HashSet::from([42]));
    // The list replaces the old one: 10 got off, 9 still rides.
    super::seat_passengers(&mut entities, 42, &[9], &[9, 10]);
    assert_eq!(entities[&10].vehicle, None);
    assert_eq!(entities[&9].vehicle, Some(42));
    // startRiding leaves the old vehicle first.
    super::seat_passengers(&mut entities, 43, &[9], &[]);
    assert_eq!(vehicles(&entities), HashSet::from([43]));
    // An empty list: nobody rides 43 any more.
    super::seat_passengers(&mut entities, 43, &[], &[9]);
    assert!(vehicles(&entities).is_empty());
}
/// A `SetPassengers` list is looked up as a set: the seats come out as the
/// scan of the list once per entity had them, duplicates, ids this client
/// doesn't track and entities on another vehicle included.
#[test]
fn a_passenger_set_seats_as_the_list_scan_did() {
    use std::collections::HashMap;
    // The seating before the set: `contains` on the list for every entity.
    fn scan(entities: &mut HashMap<i32, super::Tracked>, vehicle: u32, passengers: &[i32]) {
        for (id, t) in entities.iter_mut() {
            if passengers.contains(id) {
                t.vehicle = Some(vehicle);
            } else if t.vehicle == Some(vehicle) {
                t.vehicle = None;
            }
        }
    }
    let tracked = |vehicle: Option<u32>| super::Tracked {
        kind: "minecraft:item_display".to_owned(),
        uuid: 0,
        position: [0.0, 64.0, 0.0],
        codec_base: [0.0, 64.0, 0.0],
        silent: false,
        spawn_data: 0,
        vehicle,
        pose: mod_api::Pose::Standing,
        size_answer: None,
        tick_count: 0,
    };
    // 1 rides 40 and stays listed, 2 rides 40 and is no longer listed, 3
    // rides 41, 4 and -5 ride nothing; 99 is not tracked.
    let start = || {
        HashMap::from([
            (1, tracked(Some(40))),
            (2, tracked(Some(40))),
            (3, tracked(Some(41))),
            (4, tracked(None)),
            (-5, tracked(None)),
        ])
    };
    for list in [
        &[1, 4, 4, 99, -5, 3][..],
        &[][..],
        &[2, 2, 2][..],
        &[99, -1, 0][..],
    ] {
        let mut by_set = start();
        let mut by_scan = start();
        // 1 and 2 rode 40 before the list (see `start`).
        super::seat_passengers(&mut by_set, 40, list, &[1, 2]);
        scan(&mut by_scan, 40, list);
        let seats = |e: &HashMap<i32, super::Tracked>| {
            let mut seats: Vec<_> = e.iter().map(|(id, t)| (*id, t.vehicle)).collect();
            seats.sort_unstable();
            seats
        };
        assert_eq!(seats(&by_set), seats(&by_scan), "list {list:?}");
    }
    // The first list, by hand: 3 left 41 for 40, 2 got off.
    let mut seated = start();
    super::seat_passengers(&mut seated, 40, &[1, 4, 4, 99, -5, 3], &[1, 2]);
    assert_eq!(seated[&2].vehicle, None);
    assert!(
        [1, 3, 4, -5]
            .iter()
            .all(|id| seated[id].vehicle == Some(40))
    );
}
/// Seating touches only the listed passengers and the previous list: an
/// entity riding the vehicle that neither list names keeps its seat (the
/// production caller snapshots the previous list from `passenger_vehicles`,
/// so that case does not arise there), and untracked ids in either list are
/// ignored. With both lists empty nothing is looked up or changed.
#[test]
fn seat_passengers_only_touches_listed_and_previous() {
    use std::collections::HashMap;
    let tracked = |vehicle: Option<u32>| super::Tracked {
        kind: "minecraft:item_display".to_owned(),
        uuid: 0,
        position: [0.0, 64.0, 0.0],
        codec_base: [0.0, 64.0, 0.0],
        silent: false,
        spawn_data: 0,
        vehicle,
        pose: mod_api::Pose::Standing,
        size_answer: None,
        tick_count: 0,
    };
    let mut entities = HashMap::from([
        (1, tracked(Some(40))),
        (2, tracked(Some(40))),
        (3, tracked(None)),
    ]);
    super::seat_passengers(&mut entities, 40, &[3, 99], &[2, 99]);
    assert_eq!(entities[&3].vehicle, Some(40));
    assert_eq!(entities[&2].vehicle, None);
    // Not listed and not previous: untouched, by the snapshot contract.
    assert_eq!(entities[&1].vehicle, Some(40));
    super::seat_passengers(&mut entities, 40, &[], &[]);
    assert_eq!(entities[&3].vehicle, Some(40));
    // A previous passenger on another vehicle is not this vehicle's to clear.
    super::seat_passengers(&mut entities, 41, &[], &[1]);
    assert_eq!(entities[&1].vehicle, Some(40));
}
/// `ClientboundSoundEntityPacket`: the sound is heard where the entity it
/// names is — the local player included, which is no tracked entity — and
/// an id this level doesn't have plays nothing at all.
#[test]
fn a_sound_entity_is_heard_where_its_entity_is() {
    use std::collections::HashMap;
    let mut tracked = HashMap::new();
    tracked.insert(
        7,
        super::Tracked {
            kind: "minecraft:cow".to_owned(),
            uuid: 0,
            position: [8.5, 64.0, -3.5],
            codec_base: [8.5, 64.0, -3.5],
            silent: false,
            spawn_data: 0,
            vehicle: None,
            pose: mod_api::Pose::Standing,
            size_answer: None,
            tick_count: 0,
        },
    );
    let player = Some((2, [0.5, 70.0, 0.5], false));
    assert_eq!(
        super::entity_sound_state(2, player, None, &tracked, None)
            .filter(|s| !s.silent)
            .map(|s| s.position),
        Some([0.5, 70.0, 0.5]),
        "the local player is named by Remote.entity_id"
    );
    assert_eq!(
        super::entity_sound_state(7, player, None, &tracked, None)
            .filter(|s| !s.silent)
            .map(|s| s.position),
        Some([8.5, 64.0, -3.5]),
        "another entity the server spawned"
    );
    assert_eq!(
        super::entity_sound_state(9, player, None, &tracked, None)
            .filter(|s| !s.silent)
            .map(|s| s.position),
        None,
        "getEntity is null: handleSoundEntityEvent returns"
    );
    assert_eq!(
        super::entity_sound_state(2, None, None, &tracked, None)
            .filter(|s| !s.silent)
            .map(|s| s.position),
        None,
        "a player with no position yet"
    );
}
#[test]
fn a_sound_entity_retains_silence_for_players_and_non_mob_targets() {
    use std::collections::HashMap;
    let mut tracked = HashMap::new();
    tracked.insert(
        7,
        super::Tracked {
            kind: "minecraft:arrow".to_owned(),
            uuid: 0,
            position: [8.5, 64.0, -3.5],
            codec_base: [8.5, 64.0, -3.5],
            silent: true,
            spawn_data: 0,
            vehicle: None,
            pose: mod_api::Pose::Standing,
            size_answer: None,
            tick_count: 0,
        },
    );
    let state = super::entity_sound_state(7, None, None, &tracked, None).unwrap();
    assert!(state.silent);
    assert!(!state.removed);
    assert_eq!(state.position, [8.5, 64.0, -3.5]);
    let player =
        super::entity_sound_state(2, Some((2, [1.0, 2.0, 3.0], true)), None, &tracked, None)
            .unwrap();
    assert!(player.silent);
    assert!(super::entity_sound_state(9, None, None, &tracked, None).is_none());
}
#[test]
fn a_dragon_sound_uses_live_movement_without_losing_mob_metadata() {
    use horizon_client::sound_engine::SoundEntityState;
    let stale = SoundEntityState {
        position: [0.0, 64.0, 0.0],
        silent: true,
        removed: false,
    };
    let tracked = std::collections::HashMap::new();
    for position in [[24.0, 80.0, -16.0], [25.5, 81.0, -18.0]] {
        let state =
            super::entity_sound_state(7, None, Some(stale), &tracked, Some((7, position))).unwrap();
        assert_eq!(state.position, position);
        assert!(state.silent);
        assert!(!state.removed);
    }
    let unrelated =
        super::entity_sound_state(7, None, Some(stale), &tracked, Some((8, [99.0; 3]))).unwrap();
    assert_eq!(unrelated.position, stale.position);
    assert!(super::entity_sound_state(7, None, None, &tracked, Some((7, [99.0; 3]))).is_none());
}

/// Q over a slot of the inventory on a server (arismoko/horizon#3357): the predicted THROW
/// drops the stack, so the player's hand swings, as `LivingEntity.drop`
/// does for `Prediction.PREDICTED`; a plain pick up drops nothing.
#[test]
fn a_predicted_throw_from_a_slot_swings_the_hand() {
    use horizon_client::{
        banner::Banners,
        brewing::Brewing,
        crafting::Recipes,
        creative::Names,
        enchant::Enchantments,
        items::Items,
        menu::{Env, Input, Kind, Menu},
        stations::StationRecipes,
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        return;
    }
    let none = &horizon_world::loot::PackOverlay::NONE;
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = Items::catalog(&root, none, &defaults).unwrap();
    let recipes = Recipes::load(&root, &items, none, &crate::game::test_server_load()).unwrap();
    let brewing = Brewing::load(&root, &items, none);
    let banners = Banners::load(&root, &defaults);
    let station_recipes =
        StationRecipes::load(&root, &items, none, &crate::game::test_server_load());
    let enchantments = Enchantments::default();
    let names = Names::default();
    let env = Env {
        crafting_remainder: None,
        player: None,
        player_entity_id: None,
        loop_context: &crate::game::test_server_load()
            .loop_context(horizon_world::native_load_context::LoopSide::Client, []),
        items: &items,
        recipes: &recipes,
        brewing: &brewing,
        banners: &banners,
        station_recipes: &station_recipes,
        stonecutting: None,
        enchantments: &enchantments,
        names: &names,
        trade: None,
        maps: None,
        limited_crafting: false,
        can_equip: None,
        known_recipes: None,
        slot_rules: None,
        item_names: None,
    };
    let mut menu = Menu::new(Kind::Inventory);
    let cobblestone = ItemStack::new("minecraft:cobblestone", 16);
    // The first hotbar slot of InventoryMenu.
    menu.set_slot(&env, 36, Some(cobblestone));
    let (sent, threw) = super::predict_clicks(&mut menu, &env, &[(36, 0, Input::Throw)]).unwrap();
    assert!(threw, "Q over a slot drops one and swings");
    assert_eq!(menu.slot(36).map(|s| s.count), Some(15));
    assert_eq!(sent.len(), 1);
    let (_, threw) = super::predict_clicks(&mut menu, &env, &[(36, 0, Input::Pickup)]).unwrap();
    assert!(!threw, "picking the stack up drops nothing");
    let (_, threw) = super::predict_clicks(&mut menu, &env, &[(-999, 1, Input::Pickup)]).unwrap();
    assert!(threw, "one of the carried stack outside the window");
}

#[test]
fn placement_preview_checks_obstruction_without_changing_the_level() {
    use super::DryLevel;
    use horizon_core::{position::BlockPos, random::LegacyRandom};
    use horizon_world::{
        level::{
            Behaviours, LevelAccess, PlaceContext, PlaceOutcome, PlacementSource, Ticks,
            data::load_registry,
        },
        registry::BlockStateId,
    };

    struct Level {
        air: BlockStateId,
        stone: BlockStateId,
        power: BlockStateId,
        client_side: bool,
        obstructed: bool,
        loaded: bool,
        ceiling: i32,
    }
    impl horizon_world::level::BlockEntityNeighbors for Level {}
    impl LevelAccess for Level {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            if pos == BlockPos::new(0, 0, 0) {
                self.stone
            } else if pos == BlockPos::new(-1, 1, 0) {
                self.power
            } else {
                self.air
            }
        }
        fn set_raw(&mut self, _: BlockPos, _: BlockStateId) -> Option<BlockStateId> {
            panic!("preview must not write to the live level");
        }
        fn is_loaded(&self, _: BlockPos) -> bool {
            self.loaded
        }
        fn is_client_side(&self) -> bool {
            self.client_side
        }
        fn max_y(&self) -> i32 {
            self.ceiling
        }
        fn is_unobstructed(&self, pos: BlockPos, _: BlockStateId) -> bool {
            assert_eq!(pos, BlockPos::new(0, 1, 0));
            !self.obstructed
        }
        fn random(&mut self) -> &mut LegacyRandom {
            panic!("preview must not advance the live level's random source");
        }
        fn game_time(&self) -> i64 {
            0
        }
    }

    // As with the LAN tests, prepared game resources are optional locally.
    let resources = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !resources.join("block-behaviours.json").exists() {
        return;
    }
    let registry = load_registry(&resources).unwrap();
    let behaviours = Behaviours::load(&registry, &resources).unwrap();
    let mut base = Level {
        air: registry.default_state("minecraft:air").unwrap(),
        stone: registry.default_state("minecraft:stone").unwrap(),
        power: registry.default_state("minecraft:redstone_block").unwrap(),
        client_side: true,
        obstructed: false,
        loaded: true,
        ceiling: 320,
    };
    for item in [
        "minecraft:stone",
        "minecraft:oak_slab",
        "minecraft:oak_door",
        "minecraft:tnt",
        "minecraft:piston",
        "minecraft:sticky_piston",
        // GrowingPlantHeadBlock.getStateForPlacement draws a random age.
        "minecraft:twisting_vines",
    ] {
        let ctx = PlaceContext {
            clicked_pos: BlockPos::new(0, 0, 0),
            face: horizon_core::geometry::Direction::Up,
            hit: Vec3::new(0.5, 1.0, 0.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 45.0,
                sneaking: false,
            },
            item: item.into(),
            can_use_game_master_blocks: false,
        };
        for (client_side, obstructed, loaded, ceiling) in [
            (true, false, true, 320),
            (true, true, true, 320),
            (true, false, false, 320),
            (true, false, true, 1),
            (false, false, true, 320),
        ] {
            base.client_side = client_side;
            base.obstructed = obstructed;
            base.loaded = loaded;
            base.ceiling = ceiling;
            let valid = !obstructed && loaded && ceiling > 1;
            let mut preview = DryLevel::new(&base);
            let mut ticks = Ticks::default();
            let outcome = behaviours.place_block(&mut preview, &mut ticks, &ctx);
            assert_eq!(
                matches!(outcome, PlaceOutcome::Placed { .. }),
                valid,
                "{item}, obstructed={obstructed}, loaded={loaded}, ceiling={ceiling}"
            );
            assert_eq!(preview.changed.is_empty(), !valid);
            if valid
                && matches!(
                    item,
                    "minecraft:tnt" | "minecraft:piston" | "minecraft:sticky_piston"
                )
            {
                assert_eq!(
                    registry
                        .state(preview.block_state(BlockPos::new(0, 1, 0)))
                        .unwrap()
                        .name,
                    if item == "minecraft:tnt" && !client_side {
                        "minecraft:air"
                    } else {
                        item
                    },
                    "powered {item}, client_side={client_side}"
                );
                assert_eq!(
                    ticks.block_events.is_empty(),
                    client_side || item == "minecraft:tnt",
                    "only the server starts a powered piston"
                );
            }
            assert_eq!(base.block_state(BlockPos::new(0, 1, 0)), base.air);
        }
    }
}

#[test]
fn the_creative_sync_covers_inventory_menu_slots_5_to_45_once_each() {
    // CreativeInventoryListener sends every InventoryMenu slot but the crafting ones: the
    // armour (5..=8), the inventory (9..=44) and the off hand (45).
    let stack = |item: &str| Some(ItemStack::new(item, 1));
    let inventory: Vec<_> = (0..36)
        .map(|i| stack(&format!("minecraft:item_{i}")))
        .collect();
    let offhand = stack("minecraft:shield");
    let armor = [
        stack("minecraft:diamond_helmet"),
        stack("minecraft:diamond_chestplate"),
        stack("minecraft:diamond_leggings"),
        stack("minecraft:diamond_boots"),
    ];
    let stacks = super::creative_sync_stacks(&inventory, &offhand, &armor);
    assert_eq!(stacks.len(), super::CREATIVE_SYNCED);
    let mut slots: Vec<i16> = (0..stacks.len()).map(super::creative_sync_slot).collect();
    // Each entry goes to the menu slot that holds that stack.
    for (i, &slot) in slots.iter().enumerate() {
        let game_slot = Game::inventory_screen_slot("inventory", i32::from(slot)).unwrap();
        let expected = match game_slot {
            0..36 => &inventory[game_slot],
            564 => &offhand,
            560..564 => &armor[game_slot - 560],
            _ => panic!("entry {i} went to game slot {game_slot}"),
        };
        assert_eq!(&stacks[i], expected, "entry {i}, menu slot {slot}");
    }
    slots.sort();
    assert_eq!(slots, (5..=45).collect::<Vec<i16>>());
}

#[test]
fn a_server_slot_update_leaves_an_unsent_creative_click_to_be_sent() {
    let stack = |item: &str| Some(ItemStack::new(item, 1));
    let none = || vec![None; super::CREATIVE_SYNCED];
    // Synced: nothing. A click puts a helmet on (entry 37, not sent yet), then the server
    // sets hotbar slot 0 (a pickup): only that entry counts as synced.
    let mut synced = none();
    let mut before = none();
    before[37] = stack("minecraft:diamond_helmet");
    let mut now = before.clone();
    now[0] = stack("minecraft:stick");
    super::mark_synced(&mut synced, &before, now.clone());
    assert_eq!(synced[0], now[0]);
    assert_eq!(
        synced[37], None,
        "the helmet still differs, so the next tick sends it"
    );
}

#[test]
fn every_inventory_menu_slot_is_a_game_slot_and_45_is_the_off_hand() {
    // InventoryMenu: result, 2x2 grid, armour, 27 + 9 inventory slots, then the off hand.
    assert_eq!(Game::inventory_screen_slot("inventory", 45), Some(564));
    let mut seen = std::collections::HashSet::new();
    for slot in 0..46 {
        let internal = Game::inventory_screen_slot("inventory", slot);
        assert!(internal.is_some_and(|i| seen.insert(i)), "slot {slot}");
    }
    assert_eq!(Game::inventory_screen_slot("inventory", 46), None);
}

#[test]
fn remote_clicks_find_slots_past_the_old_large_chest_cutoff() {
    for (menu, internal, index) in [
        ("minecraft:generic_9x6", 18, 63),
        ("minecraft:generic_9x6", 19, 64),
        ("minecraft:generic_9x6", 0, 81),
        ("minecraft:generic_9x6", 8, 89),
        ("minecraft:generic_9x6", 353, 53),
        ("minecraft:generic_9x5", 8, 80),
        ("minecraft:generic_9x4", 8, 71),
        ("minecraft:generic_9x3", 8, 62),
        ("inventory", 564, 45),
    ] {
        assert_eq!(
            Game::menu_slot_index(menu, internal),
            Some(index),
            "{menu}, game slot {internal}"
        );
    }
    assert_eq!(Game::menu_slot_index("minecraft:generic_9x6", 354), None);
    assert_eq!(Game::menu_slot_index("minecraft:generic_9x6", 564), None);
    assert_eq!(Game::menu_slot_index("unknown", 0), None);
}

#[test]
fn a_mod_menus_equipment_slots_map_to_the_armour_and_off_hand() {
    use horizon_client::containers::ModMenuType;
    let plain = ModMenuType {
        id: "test:plain",
        slots: 2,
        data_slots: 0,
        results: vec![],
        inputs: vec![],
        crafting: None,
        links: None,
        player_equipment: false,
    };
    let equip = ModMenuType {
        id: "test:charger",
        player_equipment: true,
        ..plain.clone()
    };
    assert_eq!(Game::mod_menu_screen_slot(&plain, 37), Some(8));
    assert_eq!(Game::mod_menu_screen_slot(&plain, 38), None);
    for (slot, screen) in [(38, 560), (39, 561), (40, 562), (41, 563), (42, 564)] {
        assert_eq!(
            Game::mod_menu_screen_slot(&equip, slot),
            Some(screen),
            "slot {slot}"
        );
    }
    assert_eq!(Game::mod_menu_screen_slot(&equip, 43), None);

    let full = ModMenuType {
        slots: 256,
        ..equip
    };
    for slot in 0..256 {
        assert_eq!(Game::mod_menu_screen_slot(&full, slot), Some(300 + slot));
    }
    for slot in 0..5 {
        assert_eq!(
            Game::mod_menu_screen_slot(&full, 292 + slot),
            Some(560 + slot)
        );
    }
}

/// `FireworkRocketItem.use` is SUCCESS while gliding: the main hand's
/// rocket ends the click and the off hand's shield is not raised (arismoko/horizon#3424).
/// On foot it passes, so the off hand still gets its turn.
#[test]
fn a_rocket_used_while_gliding_ends_the_click() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("items.json").exists() {
        eprintln!("skipping: no prepared resources in {}", root.display());
        return;
    }
    let registry = horizon_world::level::data::load_registry(&root).unwrap();
    let facts = horizon_client::blocks::BlockFacts::load(&root, &registry).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = horizon_client::items::Items::load(
        &root,
        &registry,
        &facts,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();
    let rocket = items.get("minecraft:firework_rocket").unwrap();
    assert!(super::use_ends_click(rocket, true), "gliding");
    assert!(!super::use_ends_click(rocket, false), "on foot");
    // Other items answer the same whether or not the player glides.
    let shield = items.get("minecraft:shield").unwrap();
    let stick = items.get("minecraft:stick").unwrap();
    for gliding in [false, true] {
        assert!(super::use_ends_click(shield, gliding));
        assert!(!super::use_ends_click(stick, gliding));
        // FoodOnAStickItem.use passes on a client: no swing while the boost cools down.
        for rod in [
            "minecraft:carrot_on_a_stick",
            "minecraft:warped_fungus_on_a_stick",
        ] {
            let rod = items.get(rod).unwrap();
            assert!(!super::use_ends_click(rod, gliding), "{}", rod.id);
        }
        // A carved pumpkin has an equip_slot (head) but is not swappable, so it has no Item.use.
        let pumpkin = items.get("minecraft:carved_pumpkin").unwrap();
        assert!(!super::use_ends_click(pumpkin, gliding));
    }
}

/// #14773: Flint and steel and fire charge useOn on a client level ends the
/// click (returning true), so when held with an unusable off-hand item, the
/// click does not fall through to UseItem or try the off hand.
#[test]
#[ignore = "daily"]
fn flint_and_steel_use_on_ends_the_click() {
    use super::super::{Audio, Game, Options, Progress, Settings, load_resources};
    use crate::game::Hit;
    use horizon_client::first_person::Hand;

    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    let (client, _server) = Pipe::pair();
    game.connect_local(client, "FlintTest").unwrap();
    game.remote.as_mut().unwrap().entity_id = 7;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.inventory[0] = Some(ItemStack::new("minecraft:flint_and_steel", 1));
    game.offhand = Some(ItemStack::new("minecraft:stick", 1));
    game.selected = 0;
    game.forced_hit = Some(Hit {
        pos: [0, 63, 0],
        face: [0, 1, 0],
        point: [0.5, 64.0, 0.5],
        inside: false,
    });

    let done = game.remote_use_block(Hand::Main);
    assert!(done, "flint and steel useOn must end the click");
}

#[test]
#[ignore = "daily"]
fn own_damage_rumbles_before_health_and_only_once() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "hurt-feedback").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 4.0)).unwrap());
            game.input_source = None;
            game.settings.controller.enabled = true;
            game.settings.controller.vibration = true;
            game.pad.in_use = true;
            let health = |health| {
                C::SetHealth(play::SetHealth {
                    health,
                    food: 20,
                    saturation: 5.0,
                })
            };
            let hit = |id| {
                C::DamageEvent(play::DamageEvent {
                    id,
                    source_type: 0,
                    cause: None,
                    direct: None,
                    position: None,
                })
            };
            let reason = |game: &mut Game<'_>| {
                game.pad_command(&["pad", "status"]).unwrap()["last_rumble"]["reason"].clone()
            };
            game.handle_packet(health(20.0)).unwrap();
            game.handle_packet(hit(8)).unwrap();
            assert!(reason(game).is_null());
            game.handle_packet(hit(7)).unwrap();
            assert_eq!(reason(game), "hurt");
            // A duplicate pulse would replace the intervening menu tick.
            game.pad_rumble(horizon_client::gamepad::Rumble::RadialSlot);
            let tick = reason(game);
            assert_ne!(tick, "hurt");
            game.handle_packet(health(16.0)).unwrap();
            assert_eq!(reason(game), tick);
            game.handle_packet(health(14.0)).unwrap();
            assert_eq!(reason(game), "hurt");
        });
    });
}

/// `LivingEntity.handleDamageEvent`: the hurt player's own client plays its
/// hurt sound at `(nextFloat() - nextFloat()) * 0.2F + 1.0F` from the player's
/// own random, not at `getVoicePitch`, which is a constant 1.0 for a player.
#[test]
#[ignore = "daily"]
fn a_damage_event_plays_the_hurt_sound_at_the_player_randoms_pitch() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "hurt-pitch").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 4.0)).unwrap());
            // A damage type the client's registries do not know: `hurt`'s own sound.
            let source = 0;
            // `new Random(42)`'s first four nextFloat()s are 0.7275637, 0.054665208,
            // 0.6832234 and 0.0479393; handleDamageEvent's
            // `(random.nextFloat() - random.nextFloat()) * 0.2F + 1.0F` makes these two,
            // worked out in Java's float arithmetic.
            game.player.as_mut().unwrap().random = horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(42),
            );
            let expected = [1.134_579_7_f32, 1.127_056_8_f32];
            game.audio.capture = Some(Vec::new());
            for _ in 0..2 {
                game.handle_packet(C::DamageEvent(play::DamageEvent {
                    id: 7,
                    source_type: source,
                    cause: None,
                    direct: None,
                    position: None,
                }))
                .unwrap();
            }
            let heard: Vec<f32> = game
                .audio
                .capture
                .as_ref()
                .unwrap()
                .iter()
                .filter(|s| s.event == "minecraft:entity.player.hurt")
                .map(|s| s.pitch)
                .collect();
            assert_eq!(heard, expected);
        });
    });
}

/// LivingEntity.handleDamageEvent keeps the red flash while the server's
/// no_hurt_sound tag is set. Removing that tag restores the first pitch draw.
#[test]
#[ignore = "daily"]
fn a_synced_quiet_hit_keeps_the_flash_and_skips_the_pitch_draws() {
    use horizon_protocol::packets::configuration::{
        RegistryData, RegistryEntry, RegistryTags, TagEntry, UpdateTags,
    };
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "quiet-hits").unwrap();
            let remote = game.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            Arc::make_mut(&mut remote.registries).add(RegistryData {
                registry: "minecraft:damage_type".into(),
                entries: vec![RegistryEntry {
                    id: "test:quiet".into(),
                    data: None,
                }],
            });
            let mut player = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
            player.random = horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(42),
            );
            game.player = Some(player);
            game.audio.capture = Some(Vec::new());
            for muted in [true, false] {
                game.handle_packet(C::UpdateTags(UpdateTags {
                    registries: vec![RegistryTags {
                        registry: "minecraft:damage_type".into(),
                        tags: vec![TagEntry {
                            name: "minecraft:no_hurt_sound".into(),
                            ids: if muted { vec![0] } else { Vec::new() },
                        }],
                    }],
                }))
                .unwrap();
                game.handle_packet(C::DamageEvent(play::DamageEvent {
                    id: 7,
                    source_type: 0,
                    cause: None,
                    direct: None,
                    position: None,
                }))
                .unwrap();
                assert_eq!(game.player.as_ref().unwrap().health.hurt_animation_time, 10);
                let heard: Vec<_> = game
                    .audio
                    .capture
                    .as_ref()
                    .unwrap()
                    .iter()
                    .filter(|s| s.event == "minecraft:entity.player.hurt")
                    .map(|s| s.pitch)
                    .collect();
                if muted {
                    assert!(heard.is_empty());
                } else {
                    assert_eq!(heard, [1.134_579_7_f32]);
                }
            }
        });
    });
}

/// #19952: an unfocused window doesn't pause a world whose level loading
/// screen is still up over `Screen::Playing` (vanilla's screen is the
/// `LevelLoadingScreen` then); once the screen closes, it pauses as before.
#[test]
#[ignore = "daily"]
fn an_unfocused_window_waits_for_the_loading_screen_to_pause() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "focus-pause-test").unwrap();
        game.title = None;
        game.screen = crate::game::Screen::Playing;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.remote
            .as_mut()
            .unwrap()
            .level_load
            .start_client_load(0, Reason::Other);
        game.focus_lost = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        game.pause_if_inactive();
        assert_eq!(
            game.screen,
            crate::game::Screen::Playing,
            "loading screen up"
        );
        game.remote.as_mut().unwrap().level_load.finish();
        game.pause_if_inactive();
        assert_eq!(
            game.screen,
            crate::game::Screen::Paused,
            "loading screen closed"
        );
    });
}

/// #20951: `Minecraft.disconnectFromWorld` sends a Realm's player back to
/// `new RealmsMainScreen(new TitleScreen())` and a server's to the server list; a lost
/// connection's `createDisconnectScreen` gives a Realm a "Back" to Realms.
#[test]
#[ignore = "daily"]
fn leaving_a_realm_returns_to_realms_and_a_server_to_its_list() {
    use horizon_client::multiplayer::{DisconnectBack, Screen as Multiplayer};
    use horizon_client::title::Mode;
    with_client_game(|game| {
        let lost = || Some(horizon_client::text::Text::literal("Connection closed"));
        for (realm, reason) in [(true, None), (false, None), (true, lost()), (false, lost())] {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "realm-leave-test").unwrap();
            game.last_server.realm = realm;
            let kicked = reason.is_some();
            game.leave_server(reason).unwrap();
            let mode = &game.title.as_ref().expect("the title screen").mode;
            match (realm, kicked) {
                (true, false) => assert!(matches!(mode, Mode::Realms(_)), "Realms"),
                (false, false) => assert!(
                    matches!(mode, Mode::Multiplayer(Multiplayer::List { .. })),
                    "the server list"
                ),
                _ => assert!(
                    matches!(
                        mode,
                        Mode::Multiplayer(Multiplayer::Disconnected { back, .. })
                            if *back == if realm {
                                DisconnectBack::Realms
                            } else {
                                DisconnectBack::ServerList
                            }
                    ),
                    "the disconnect screen, back to {}",
                    if realm { "Realms" } else { "the server list" }
                ),
            }
        }
    });
}

/// horizon-rust/horizon#21331: a server's mannequin crouches by its pose (a
/// later shared-flags packet keeps it crouched) and the client's entity tick
/// swims it forward in the swimming pose. #22063: it also lies down in the
/// sleeping pose (and stands again when the pose changes back), and an empty
/// `DATA_DESCRIPTION` hides its label instead of showing the default one.
#[test]
#[ignore = "daily"]
fn a_servers_mannequin_is_drawn_in_its_pose() {
    use horizon_client::pose::Pose;
    let data = |game: &mut Game<'_>, values: Vec<(u8, i32, Value)>| {
        game.handle_packet(C::SetEntityData(play::SetEntityData { id: 66, values }))
            .unwrap();
    };
    let mannequin = |game: &Game<'_>| game.mobs.iter().find(|m| m.id == 66).unwrap().clone();
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "mannequin-client").unwrap();
        game.remote.as_mut().unwrap().entity_id = 42;
        game.spawn_entity(66, 66, "minecraft:mannequin", [0.5, 64.0, 0.5], [0.0; 3]);

        data(
            game,
            vec![(6, serializer::POSE, Value::Id(Pose::Crouching.id()))],
        );
        assert!(
            mannequin(game).extra.crouching,
            "the pose crouches the model"
        );
        data(game, vec![(0, serializer::BYTE, Value::Byte(1))]);
        assert!(
            mannequin(game).extra.crouching,
            "a flags-only packet keeps the crouch"
        );

        data(
            game,
            vec![(6, serializer::POSE, Value::Id(Pose::Swimming.id()))],
        );
        assert!(!mannequin(game).extra.crouching);
        for _ in 0..12 {
            game.tick_remote_entities(true);
        }
        assert_eq!(mannequin(game).extra.swim.amount(1.0), 1.0, "swum forward");

        // Sleeping: the model lies along its body yaw, not standing. Back to
        // standing (the server's `/data merge ... pose:"standing"`), it stands.
        let up_y = |game: &Game<'_>| {
            horizon_client::mobs::render::base_transform_at(
                &mannequin(game),
                1.0,
                glam::Mat4::IDENTITY,
            )
            .transform_vector3(glam::Vec3::Y)
            .y
            .abs()
        };
        data(
            game,
            vec![(6, serializer::POSE, Value::Id(Pose::Sleeping.id()))],
        );
        for _ in 0..12 {
            game.tick_remote_entities(true);
        }
        assert_eq!(
            mannequin(game).extra.avatar_pose,
            Pose::Sleeping,
            "the sleeping pose arrived"
        );
        assert!(up_y(game) < 1.0e-4, "sleeping, the model lies flat");
        data(
            game,
            vec![(6, serializer::POSE, Value::Id(Pose::Standing.id()))],
        );
        for _ in 0..12 {
            game.tick_remote_entities(true);
        }
        assert_eq!(mannequin(game).extra.avatar_pose, Pose::Standing);
        // `AvatarRenderer.scale`: 0.9375.
        assert!(
            (up_y(game) - 0.9375).abs() < 1.0e-4,
            "standing again, the model stands"
        );

        // `hide_description`: an empty DATA_DESCRIPTION hides the label.
        use horizon_client::mobs::MannequinDescription as D;
        assert_eq!(mannequin(game).extra.description, D::Default);
        data(
            game,
            vec![(19, serializer::OPTIONAL_COMPONENT, Value::OptText(None))],
        );
        assert_eq!(
            mannequin(game).extra.description,
            D::Hidden,
            "an empty description hides the label"
        );
        assert!(
            mannequin(game).extra.description.component().is_none(),
            "no description component is drawn"
        );
        data(
            game,
            vec![(
                19,
                serializer::OPTIONAL_COMPONENT,
                Value::OptText(D::Default.component()),
            )],
        );
        assert_eq!(mannequin(game).extra.description, D::Default);
    });
}

/// `Entity.DATA_NO_GRAVITY_ID` on a dropped item reaches the client's copy
/// (`ItemEntity.noGravity`), so it stays suspended instead of falling: on
/// the spawn packet (flag before the stack), in a flag-only packet, and
/// cleared again by the next flag packet.
#[test]
#[ignore = "daily"]
fn dropped_item_no_gravity_metadata_reaches_the_client() {
    use horizon_protocol::item::Stack;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "item-no-gravity-client")
            .unwrap();
        game.remote.as_mut().unwrap().pending_items.insert(
            67,
            super::entity_updates::PendingItem {
                position: [0.5, 10.0, 0.5],
                velocity: Vec3::ZERO,
                no_gravity: false,
            },
        );
        let stone = Stack::new(game.item_id("minecraft:stone"), 1);
        let data = |game: &mut Game<'_>, values: Vec<(u8, i32, Value)>| {
            game.handle_packet(C::SetEntityData(play::SetEntityData { id: 67, values }))
                .unwrap();
        };
        let item = |game: &Game<'_>| game.dropped.iter().find(|d| d.id == 67).unwrap().clone();

        // Spawn: the no-gravity flag arrives before the stack in one packet.
        data(
            game,
            vec![
                (5, serializer::BOOLEAN, Value::Bool(true)),
                (8, serializer::ITEM_STACK, Value::Item(Some(stone))),
            ],
        );
        assert!(item(game).no_gravity, "the spawn flag is kept");
        assert_eq!(&*item(game).stack.item, "minecraft:stone");

        // A flag-only packet clears it; the stack is untouched.
        data(game, vec![(5, serializer::BOOLEAN, Value::Bool(false))]);
        assert!(!item(game).no_gravity, "the clear reaches the client");

        // And a later flag-only packet sets it again.
        data(game, vec![(5, serializer::BOOLEAN, Value::Bool(true))]);
        assert!(item(game).no_gravity, "the set reaches the client");
    });
}
#[test]
#[ignore = "daily"]
fn npc_skin_survives_same_frame_player_info_remove_and_respawn_clears_weather() {
    use horizon_client::skins::Textures;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "npc-weather-client").unwrap();

        let npc_uuid: u128 = 0x1234_5678_9abc_def0_1234_5678_9abc_def0;
        let tex = Textures {
            skin: Some("skins/npc".into()),
            slim: true,
            ..Textures::default()
        };
        game.remote.as_mut().unwrap().skin_textures.insert(
            npc_uuid,
            super::StoredTextures {
                textures: tex.clone(),
                property: None,
                verified: true,
            },
        );

        let player_kind = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:player")
            .unwrap();
        // Vanilla refuses a player entity with no player-info entry, so the
        // roster entry lands first, then the spawn, then its removal below.
        game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1,
            entries: vec![play::PlayerInfo {
                uuid: npc_uuid,
                name: Some("Npc".into()),
                ..Default::default()
            }],
        }))
        .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 901,
            uuid: npc_uuid,
            kind: player_kind,
            position: [1.0, 64.0, 1.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        game.handle_packet(C::PlayerInfoRemove(play::PlayerInfoRemove {
            uuids: vec![npc_uuid],
        }))
        .unwrap();
        assert_eq!(
            game.remote
                .as_ref()
                .unwrap()
                .level_player_textures
                .get(&901)
                .map(|stored| &stored.textures),
            Some(&tex)
        );

        // Cross-dimension respawn clears rain/thunder weather.
        game.world.weather.raining = true;
        game.world.weather.thundering = true;
        game.world.weather.rain_level = (1.0, 1.0);
        game.world.weather.thunder_level = (1.0, 1.0);
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: play::SpawnInfo {
                dimension_type: 1,
                dimension: "minecraft:the_nether".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            keep: 0,
        }))
        .unwrap();
        assert!(!game.world.weather.raining);
        assert!(!game.world.weather.thundering);
        assert_eq!(game.world.weather.rain_level, (0.0, 0.0));
        assert_eq!(game.world.weather.thunder_level, (0.0, 0.0));
    });
}

#[test]
#[ignore = "daily"]
fn open_screen_replacement_clears_station_and_separates_container_state_ids() {
    use horizon_client::menu::Input;
    use horizon_protocol::item::Stack;
    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (mut reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);

        let anvil = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:anvil")
            .unwrap();
        let chest = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:menu")
            .unwrap()
            .id("minecraft:generic_9x3")
            .unwrap();

        // 1. Open anvil station, then replace directly with a chest without ContainerClose.
        game.handle_packet(C::OpenScreen(play::OpenScreen {
            container: 1,
            menu: anvil,
            title: Tag::String("Anvil".into()),
        }))
        .unwrap();
        assert!(game.station.is_some());

        game.handle_packet(C::OpenScreen(play::OpenScreen {
            container: 2,
            menu: chest,
            title: Tag::String("Menu".into()),
        }))
        .unwrap();
        assert!(
            game.station.is_none(),
            "replacing a workstation with a chest must clear self.station"
        );
        assert!(game.container.is_some());
        assert_eq!(game.remote_menu(), (2, "minecraft:generic_9x3".to_owned()));

        // 2. While container 2 has a carried item and state_id=7, ContainerSetContent(0, state=42)
        //    must NOT wipe game.carried and must update inventory_state_id independently.
        let stone = game.item_id("minecraft:stone");
        game.handle_packet(C::ContainerSetContent(play::ContainerSetContent {
            container: 2,
            state: 7,
            items: vec![None; 27 + 36],
            carried: Some(Stack::new(stone, 4)),
        }))
        .unwrap();
        assert_eq!(game.carried.as_ref().map(|s| s.count), Some(4));

        game.handle_packet(C::ContainerSetContent(play::ContainerSetContent {
            container: 0,
            state: 42,
            items: vec![None; 46],
            carried: None,
        }))
        .unwrap();
        assert_eq!(
            game.carried.as_ref().map(|s| s.count),
            Some(4),
            "container 0 sync must not clear carried item while container 2 is open"
        );
        let r = game.remote.as_ref().unwrap();
        assert_eq!(r.inventory_state_id, 42);
        assert_eq!(r.menu_state_id, 7);
        let open_menu = game
            .local_player()
            .and_then(|p| p.container_menu(game))
            .expect("open chest menu handle");
        assert_eq!(open_menu.state_id(game), Some(7));
        game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
            container: 2,
            state: 9,
            slot: 0,
            item: None,
        }))
        .unwrap();
        assert_eq!(open_menu.state_id(game), Some(9));

        // 3. After closing container 2, the old handle returns None, the inventory handle reads
        //    inventory_state_id (42), and throwing/clicking in inventory uses inventory_state_id (42).
        game.handle_packet(C::ContainerClose(play::ContainerClose { container: 2 }))
            .unwrap();
        assert_eq!(open_menu.state_id(game), None);
        let inv_menu = game
            .local_player()
            .and_then(|p| p.container_menu(game))
            .expect("inventory menu handle");
        assert_eq!(inv_menu.state_id(game), Some(42));
        game.throw_click(false, Input::Throw);
        let mut got_click = false;
        for _ in 0..8 {
            let (id, body) = reader.recv().unwrap();
            if let Ok(play::Serverbound::ContainerClick(click)) =
                play::Serverbound::decode(id, &body)
            {
                assert_eq!(click.container, 0);
                assert_eq!(click.state, 42);
                got_click = true;
                break;
            }
        }
        assert!(
            got_click,
            "expected ContainerClick with inventory state_id 42"
        );
    });
}

#[test]
#[ignore = "daily"]
fn mannequin_resolves_profile_texture_and_slim_model_overrides() {
    with_client_game(|game| {
        let Some(mannequin_type) = game.res.mob_types().get("minecraft:mannequin").cloned() else {
            return;
        };
        let Some(sample_rect) = game.gui.atlas.sprites.values().next().copied() else {
            return;
        };

        // 1. Vanilla texture override + slim model override (works even without remote connection)
        game.gui
            .atlas
            .sprites
            .insert("entity/player/slim/steve".to_string(), sample_rect);
        let mut m1 = Mob::new(100, mannequin_type.clone(), Vec3::ZERO, 0.0);
        m1.profile = Some(horizon_protocol::entity_data::Profile {
            body: Some("minecraft:entity/player/slim/steve".to_string()),
            slim: Some(true),
            ..Default::default()
        });

        // 2. Mod/resource-pack texture override once loaded into the atlas
        game.gui
            .atlas
            .sprites
            .insert("patch/dloppi/companion".to_string(), sample_rect);
        let mut m2 = Mob::new(101, mannequin_type.clone(), Vec3::ZERO, 0.0);
        m2.profile = Some(horizon_protocol::entity_data::Profile {
            body: Some("dloppi:companion".to_string()),
            slim: Some(true),
            ..Default::default()
        });

        // 3. Slim-only override with default skin
        let mut m3 = Mob::new(102, mannequin_type, Vec3::ZERO, 0.0);
        m3.profile = Some(horizon_protocol::entity_data::Profile {
            slim: Some(true),
            ..Default::default()
        });

        game.mobs.push(m1);
        game.mobs.push(m2);
        game.mobs.push(m3);

        game.update_mannequin_skins();

        let m1 = game.mobs.iter().find(|m| m.id == 100).unwrap();
        assert_eq!(m1.skin.as_deref(), Some("entity/player/slim/steve"));
        assert!(m1.slim);

        let m2 = game.mobs.iter().find(|m| m.id == 101).unwrap();
        assert_eq!(m2.skin.as_deref(), Some("patch/dloppi/companion"));
        assert!(m2.slim);

        let m3 = game.mobs.iter().find(|m| m.id == 102).unwrap();
        assert_eq!(m3.skin, None);
        assert!(m3.slim);
    });
}

/// `ClientMannequin.tick` and `PlayerInfo.getSkin` resolve a skin whatever the HUD shows: a
/// server's player gets its skin on a frame with chat open or the HUD hidden (F1), not only
/// on frames that draw the tab list layer.
#[test]
#[ignore = "daily"]
fn a_servers_player_gets_its_skin_with_chat_open_or_the_hud_hidden() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "skins-client").unwrap();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player.as_mut().unwrap().entity_id = 42;
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let player = crate::game::perspective::player_type(&root).unwrap();
        game.mobs
            .push(Mob::new(66, player, Vec3::new(2.0, 0.0, 0.0), 0.0));
        let remote = game.remote.as_mut().unwrap();
        remote.entity_id = 42;
        remote.logged_in = true;
        remote.level_players.insert(66, 0x1234);
        let skin = |game: &Game<'_>| game.mobs.iter().find(|m| m.id == 66).unwrap().skin.clone();
        // Maps hold every map slot, so none is lent to the skins: the one slot below is all.
        for i in 1..=horizon_client::hud::MAP_SLOTS as i32 {
            game.maps.slots.claim(-i).unwrap();
        }

        for (screen, hide_gui) in [
            (Screen::Chat, false),
            (Screen::Playing, true),
            (Screen::Social, false),
            (Screen::Social, true),
        ] {
            game.screen = screen;
            game.ui.hide_gui = hide_gui;
            game.mobs.iter_mut().find(|m| m.id == 66).unwrap().skin = None;
            let saved_slots = std::mem::replace(
                &mut game.skin_slots,
                horizon_client::skins::SkinSlots::new(1),
            );
            assert_eq!(game.skin_slots.place("test:drawn".into()), Some((0, None)));
            game.skin_downloads.borrow_mut().drawn("test:drawn");
            let _ = game.hud_layers([320, 240]);
            let evicted = game.skin_slots.place("test:other".into());
            game.skin_slots = saved_slots;
            assert!(
                skin(game).is_some(),
                "{screen:?}, hide_gui {hide_gui}: the player wears a skin"
            );
            assert_eq!(
                evicted, None,
                "{screen:?}, hide_gui {hide_gui}: skin slots flush only once per frame"
            );
        }
    });
}

/// `LivingEntity.updateUsingItem` draws the use crumbs for every living
/// copy: a remote mob with a particle-bearing consumable in its hand (here
/// a wandering trader eating at the emit tick) puffs item crumbs at its
/// mouth, as a remote player does.
#[test]
#[ignore = "daily"]
fn a_remote_mobs_use_draws_its_crumbs() {
    use horizon_client::particles::ParticleType;
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "trader-client").unwrap();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:wandering_trader")
            .unwrap()
            .clone();
        let mut mob = Mob::new(77, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
        // An apple's 32-tick use at its 9th tick leaves 24 remaining:
        // past the 21.875% threshold and on the every-4-ticks emit.
        mob.extra.using_item = 9;
        mob.extra.set_slot_stack(
            horizon_items::equipment::MAINHAND,
            Some(ItemStack::new("minecraft:apple", 1)),
        );
        game.mobs.push(mob);
        game.particles.requested = Some(Vec::new());
        game.tick_remote_entities(true);
        let requested = game.particles.requested.as_ref().unwrap();
        assert!(
            requested
                .iter()
                .any(|(options, _, _)| options.ty == ParticleType::Item),
            "{requested:?}"
        );
    });
}

/// The equipped stack's own consumable wins over the item default: an apple
/// whose override sets `has_consume_particles=false` draws no crumbs at the
/// emit tick, where the plain apple above does.
#[test]
#[ignore = "daily"]
fn a_remote_mobs_use_with_particles_overridden_off_draws_no_crumbs() {
    use horizon_client::particles::ParticleType;
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "trader-client").unwrap();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:wandering_trader")
            .unwrap()
            .clone();
        let mut mob = Mob::new(77, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
        mob.extra.using_item = 9;
        let mut stack = ItemStack::new("minecraft:apple", 1);
        stack.data_mut().set_other(
            "minecraft:consumable",
            Some(
                horizon_core::nbt::parse_snbt(
                    "{consume_seconds:1.6f,has_consume_particles:0b,on_consume_effects:[]}",
                )
                .unwrap()
                .0,
            ),
        );
        mob.extra
            .set_slot_stack(horizon_items::equipment::MAINHAND, Some(stack));
        game.mobs.push(mob);
        game.particles.requested = Some(Vec::new());
        game.tick_remote_entities(true);
        let requested = game.particles.requested.as_ref().unwrap();
        assert!(
            !requested
                .iter()
                .any(|(options, _, _)| options.ty == ParticleType::Item),
            "{requested:?}"
        );
    });
}

/// `VehicleEntity`'s synched hurt counters drive the wobble a remote
/// client draws for a minecart (`AbstractMinecartRenderer` reads
/// hurtTime/hurtDir/damage), and `AbstractMinecart.animateHurt` flips
/// them on a hurt animation; both count down on the client's own tick.
#[test]
#[ignore = "daily"]
fn a_remote_minecart_wobbles_from_its_synched_hurt_counters() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "cart-wobble").unwrap();
        game.remote.as_mut().unwrap().entity_id = 7;
        game.carts.push(super::super::minecarts::Minecart::new(
            42,
            super::super::minecarts::CartKind::Rideable,
            Vec3::new(0.5, 64.0, 0.5),
        ));
        assert_eq!(game.carts.len(), 1);
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 42,
            values: vec![
                (8, serializer::INT, Value::Int(10)),
                (9, serializer::INT, Value::Int(-1)),
                (10, serializer::FLOAT, Value::Float(20.0)),
            ],
        }))
        .unwrap();
        let c = &game.carts[0];
        assert_eq!((c.hurt_time, c.hurt_dir, c.damage), (10, -1, 20.0));
        // `animateHurt`: direction flips, time restarts, damage grows
        // tenfold on itself (20 + 20 * 10).
        game.handle_packet(C::HurtAnimation(play::HurtAnimation { id: 42, yaw: 0.0 }))
            .unwrap();
        let c = &game.carts[0];
        assert_eq!((c.hurt_time, c.hurt_dir, c.damage), (10, 1, 220.0));
        // The client's own tick counts both down (`AbstractMinecart.tick`).
        game.tick_remote_objects(|_, at| at, |_, yaw| yaw, |_| false);
        let c = &game.carts[0];
        assert_eq!((c.hurt_time, c.damage), (9, 219.0));

        // A boat's synched counters behave the same (`AbstractBoat`'s
        // `animateHurt` multiplies damage by 11 too, and its tick counts
        // both down).
        game.boats.push(super::super::boats::Boat::new(
            43,
            "oak".into(),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        ));
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 43,
            values: vec![
                (8, serializer::INT, Value::Int(10)),
                (9, serializer::INT, Value::Int(-1)),
                (10, serializer::FLOAT, Value::Float(20.0)),
            ],
        }))
        .unwrap();
        let b = &game.boats[0];
        assert_eq!((b.hurt_time, b.hurt_dir, b.damage), (10, -1, 20.0));
        game.handle_packet(C::HurtAnimation(play::HurtAnimation { id: 43, yaw: 0.0 }))
            .unwrap();
        let b = &game.boats[0];
        assert_eq!((b.hurt_time, b.hurt_dir, b.damage), (10, 1, 220.0));
        game.tick_remote_objects(|_, at| at, |_, yaw| yaw, |_| false);
        let b = &game.boats[0];
        assert_eq!((b.hurt_time, b.damage), (9, 219.0));
    });
}
/// The listed players' skins at the Remote level: a resolved skin reads the model
/// `update_remote_skins` kept (`skin_slim`), the launcher's offline skin included,
/// a skin still downloading reads the profile's default with the model the
/// default's path names, and hat visibility follows each tab entry, defaulting
/// shown where a listed UUID has none yet.
#[test]
#[ignore = "daily"]
fn listed_player_skins_read_the_resolved_and_default_models() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "listed-skins-test").unwrap();
        let remote = game.remote.as_mut().unwrap();
        // Resolved skins: 1 slim, 2 wide, 3 the launcher's offline skin, slim,
        // which `skin_textures` never holds, so its model lives only in
        // `skin_slim`. 4 and 9 are still downloading: their defaults are slim
        // and wide. 5 has a resolved skin but is not listed, so it is not read.
        remote.listed = [1, 2, 3, 4, 9].into_iter().collect();
        remote.skins = [
            (1, "skins/abc123".to_owned()),
            (2, "skins/def456".to_owned()),
            (3, "horizon/offline_skin".to_owned()),
            (5, "skins/unlisted".to_owned()),
        ]
        .into_iter()
        .collect();
        remote.skin_slim = [1, 3].into_iter().collect();
        remote.skin_textures.clear();
        // Hat visibility is the tab entry's own state: 1 and 4 hide theirs, 2
        // shows its, and 3 and 9 have no tab entry yet, so they read shown.
        remote.tab_players.clear();
        for (uuid, show_hat) in [(1, false), (2, true), (4, false)] {
            let mut player = horizon_client::tab_list::TabPlayer::new(uuid, "listed");
            player.show_hat = show_hat;
            remote.tab_players.insert(uuid, player);
        }
        let mut skins = remote.listed_player_skins();
        skins.sort_by_key(|(uuid, _, _, _)| *uuid);
        assert_eq!(
            skins,
            vec![
                (1, "skins/abc123".to_owned(), true, false),
                (2, "skins/def456".to_owned(), false, true),
                (3, "horizon/offline_skin".to_owned(), true, true),
                (4, "entity/player/slim/makena".to_owned(), true, false),
                (9, "entity/player/wide/alex".to_owned(), false, true),
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn world_snapshot_keeps_retained_columns_and_the_view_radius() {
    use crate::game::{execution_role::ExecutionRole, native_entity_refs::tests::with_game};
    use horizon_client::studio::{McprReader, Metadata, StudioRecorder};
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = std::env::temp_dir().join(format!(
        "horizon_snapshot_window_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mcpr_path = dir.join("snapshot.mcpr");

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "SnapshotWindow").unwrap();
        let chunk_pkt = air_chunk_packet(game.res.facts().air.0 as i32);

        game.handle_packet(C::SetChunkCacheRadius(play::Distance { distance: 2 }))
            .unwrap();
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 0,
            z: 0,
        }))
        .unwrap();
        game.handle_packet(chunk_pkt(0, 0)).unwrap();
        game.handle_packet(chunk_pkt(1, 0)).unwrap();
        // (0, 0) is where the player is; (40, 0) is left behind. The centre then sits on
        // (20, 0), as it briefly does on an old place during a proxy switch.
        for x in [40, 20] {
            game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x,
                z: 0,
            }))
            .unwrap();
            game.handle_packet(chunk_pkt(x, 0)).unwrap();
        }
        for x in [0, 40] {
            assert!(game.world.chunks.contains_key(&(x, 0)));
        }

        // A forgotten slot still holds blocks, but writing it as a new
        // LevelChunkWithLight would restore its old mesh on playback.
        game.handle_packet(C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [1, 0] }))
            .unwrap();
        assert!(game.world.chunks.contains_key(&(1, 0)));
        assert!(!game.streaming.is_lit(1, 0));

        let recorder = StudioRecorder::start(mcpr_path.clone(), Metadata::default()).unwrap();
        game.dump_world_snapshot_to_recorder(&recorder);
        recorder.stop().unwrap();
    });

    let mut reader = McprReader::open(&mcpr_path).unwrap();
    let mut recorded_chunks = Vec::new();
    let mut radius = None;
    let mut center = None;
    while let Some(packet) = reader.next_packet().unwrap() {
        match C::decode(packet.id, &packet.payload) {
            Ok(C::LevelChunkWithLight(chunk)) => recorded_chunks.push((chunk.x, chunk.z)),
            // Playback evicts by the same ring as the live connection.
            Ok(C::Login(login)) => radius = Some(login.chunk_radius),
            Ok(C::SetChunkCacheCenter(p)) => center = Some((p.x, p.z)),
            _ => {}
        }
    }
    // The column in view goes first, then the retained ones.
    assert_eq!(recorded_chunks, vec![(20, 0), (0, 0), (40, 0)]);
    assert_eq!(radius, Some(2));
    assert_eq!(
        center,
        Some((20, 0)),
        "the cache's centre, not the player's"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "daily"]
fn client_five_reads_window_tick_count_bar_facts_and_channel() {
    use horizon_protocol::packets::play::{
        TrackedWaypoint, WaypointId, WaypointTarget, waypoint_operation,
    };
    use mod_api::{ClientHost, PayloadId};

    with_client_game(|game| {
        // 1. Window size: no window reads None.
        assert_eq!((&*game as &dyn ClientHost).window_size(), None);

        // 5. Channel check: false before any connection.
        let chan = PayloadId("test:chan".into());
        assert!(!(&*game as &dyn ClientHost).has_channel(&chan));

        let (client, _server) = Pipe::pair();
        game.connect_local(client, "five-reads-client").unwrap();
        assert!(!(&*game as &dyn ClientHost).has_channel(&chan));

        let horse_kind = game.res.mob_types().get("minecraft:horse").unwrap().clone();
        let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let camel_kind = game.res.mob_types().get("minecraft:camel").unwrap().clone();

        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player.as_mut().unwrap().entity_id = 10;

        let mut horse = Mob::new(30, horse_kind, Vec3::ZERO, 0.0);
        horse.extra.set_saddled(true);
        let mut pig = Mob::new(31, pig_kind, Vec3::ZERO, 0.0);
        pig.extra.set_saddled(true);
        let mut camel = Mob::new(32, camel_kind, Vec3::ZERO, 0.0);
        camel.extra.set_saddled(true);
        game.mobs.extend([horse, pig, camel]);

        let remote = game.remote.as_mut().unwrap();
        remote.entity_id = 10;
        remote.logged_in = true;
        // As after a real Login: the overworld is the heard level, so a
        // same-dimension Respawn keeps the level (and its tracked entities).
        remote.heard_level = Some("minecraft:overworld".into());
        for (id, kind) in [
            (30, "minecraft:horse"),
            (31, "minecraft:pig"),
            (32, "minecraft:camel"),
            (40, "minecraft:item_display"),
        ] {
            remote.entities.insert(
                id,
                super::Tracked {
                    kind: kind.to_owned(),
                    uuid: id as u128,
                    position: [0.0; 3],
                    codec_base: [0.0; 3],
                    silent: false,
                    spawn_data: 0,
                    vehicle: None,
                    pose: mod_api::Pose::Standing,
                    size_answer: None,
                    tick_count: 0,
                },
            );
        }

        // 2. Client tick_count: starts at 0 for local player and tracked entities.
        let player_ref = game.entity(10).unwrap();
        let horse_ref = game.entity(30).unwrap();
        let pig_ref = game.entity(31).unwrap();
        let display_ref = game.entity(40).unwrap();
        assert_eq!(player_ref.tick_count(game), Some(0));
        assert_eq!(horse_ref.tick_count(game), Some(0));
        assert_eq!(pig_ref.tick_count(game), Some(0));
        assert_eq!(display_ref.tick_count(game), Some(0));

        let counts = |game: &Game<'_>| {
            [player_ref, horse_ref, pig_ref].map(|entity| entity.tick_count(game).unwrap())
        };
        // The player has not loaded yet, but commonTick precedes LocalPlayer.tick.
        game.tick_remote_player_body(true, false).unwrap();
        let running = counts(game);
        assert_eq!(running, [1, 1, 1]);
        assert_eq!(display_ref.tick_count(game), Some(1));

        game.riding = Some(30);
        game.tick_remote_player_body(false, false).unwrap();
        let frozen = counts(game);
        assert_eq!(frozen, [2, 2, 1]);
        assert_eq!(display_ref.tick_count(game), Some(1));

        // 3. Contextual bar facts: jumpable_vehicle & has_waypoints.
        game.riding = None;
        assert_eq!((&*game as &dyn ClientHost).jumpable_vehicle(), None);
        game.riding = Some(30);
        game.remote.as_mut().unwrap().first_passenger = true;
        assert_eq!(
            (&*game as &dyn ClientHost).jumpable_vehicle(),
            Some(horse_ref)
        );
        game.remote.as_mut().unwrap().first_passenger = false;
        assert_eq!((&*game as &dyn ClientHost).jumpable_vehicle(), None);
        game.remote.as_mut().unwrap().first_passenger = true;
        game.riding = Some(31); // saddled pig cannot jump
        assert_eq!((&*game as &dyn ClientHost).jumpable_vehicle(), None);
        // Past the stand-up transition, or refuse_to_move would still hold.
        game.mobs[2].age = 100;
        game.riding = Some(32); // standing saddled camel can jump
        assert_eq!(
            (&*game as &dyn ClientHost).jumpable_vehicle(),
            Some(game.entity(32).unwrap())
        );
        // Sitting camel refuses to move -> not jumpable.
        game.mobs[2].extra.camel_sitting = true;
        assert_eq!((&*game as &dyn ClientHost).jumpable_vehicle(), None);

        // Waypoints.
        assert!(!(&*game as &dyn ClientHost).has_waypoints());
        let wp_id = 0x1234_5678u128;
        game.handle_waypoint(&TrackedWaypoint {
            operation: waypoint_operation::TRACK,
            id: WaypointId::Uuid(wp_id),
            style: mod_api::Identifier::parse("minecraft:default").unwrap(),
            color: None,
            target: WaypointTarget::Block([10, 64, 10]),
        });
        assert!((&*game as &dyn ClientHost).has_waypoints());
        game.remote.as_mut().unwrap().reconfiguring = Some(1);
        assert!(!(&*game as &dyn ClientHost).has_waypoints());
        game.remote.as_mut().unwrap().reconfiguring = None;
        game.handle_waypoint(&TrackedWaypoint {
            operation: waypoint_operation::UNTRACK,
            id: WaypointId::Uuid(wp_id),
            style: mod_api::Identifier::parse("minecraft:default").unwrap(),
            color: None,
            target: WaypointTarget::Empty,
        });
        assert!(!(&*game as &dyn ClientHost).has_waypoints());

        // Respawn resets local player tick_count to 0 while tracked entities keep theirs.
        let spawn = overworld_spawn(0, true);
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn.clone(),
            keep: 0,
        }))
        .unwrap();
        // Respawn replaces the LocalPlayer (and its listener epoch): read the
        // counters through fresh handles, placing the player if it was dropped.
        if game.player.is_none() {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.player.as_mut().unwrap().entity_id = 10;
        }
        assert_eq!(game.entity(10).unwrap().tick_count(game), Some(0));
        assert_eq!(game.entity(30).unwrap().tick_count(game), Some(2));
        if let Some(path) = std::env::var_os("HORIZON_CLIENT_COUNT_TRACE") {
            let respawned = [
                game.entity(10).unwrap(),
                game.entity(30).unwrap(),
                game.entity(31).unwrap(),
            ]
            .map(|entity| entity.tick_count(game).unwrap());
            std::fs::write(
                path,
                serde_json::to_vec(&[running, frozen, respawned]).unwrap(),
            )
            .unwrap();
        }

        // A fresh Login also starts the replacement LocalPlayer at 0: advance
        // past the respawn reset first, so a retained count would read 1.
        game.tick_remote_player_body(true, false).unwrap();
        assert_eq!(game.entity(10).unwrap().tick_count(game), Some(1));
        game.handle_packet(C::Login(play::Login {
            player_id: 10,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 1,
            chunk_radius: 2,
            simulation_distance: 2,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn,
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        // Login leaves the window playerless until the spawn placement packet.
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.player.as_mut().unwrap().entity_id = 10;
        assert_eq!(game.entity(10).unwrap().tick_count(game), Some(0));
    });
}

/// A listener keeps the chat when the game would clear it; a mod's own
/// `clear_chat` does not ask it.
#[test]
#[ignore = "daily"]
fn client_chat_clear_can_keep_the_chat() {
    use mod_api::prelude::NetworkClientHost;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    static ASKED: Mutex<Vec<bool>> = Mutex::new(Vec::new());
    static KEEP: AtomicBool = AtomicBool::new(false);
    struct Keep;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Keep {
        fn client_chat_clear(
            &self,
            _: &mut dyn mod_api::ClientHost,
            event: &mut mod_api::ClientChatClearEvent,
        ) -> mod_api::Flow {
            ASKED.lock().unwrap().push(event.clear_sent);
            if KEEP.load(Ordering::Relaxed) {
                return mod_api::Flow::Cancel;
            }
            mod_api::Flow::Continue
        }
    }
    mod_platform::__private::install(Arc::from([mod_api::ModEntry::new(
        "test-chat-clear",
        Box::new(Keep),
    )]));

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let line = |game: &mut super::super::Game<'_>| {
            NetworkClientHost::chat_line(game, mod_api::Text::literal("kept?")).unwrap();
            game.ui.chat.add_recent("sent");
        };
        line(game);
        ASKED.lock().unwrap().clear();

        KEEP.store(true, Ordering::Relaxed);
        game.clear_chat_unless_kept(true);
        assert_eq!(game.ui.chat.recent_lines(10), ["kept?"]);
        assert!(!game.ui.chat.recent.is_empty());

        KEEP.store(false, Ordering::Relaxed);
        game.clear_chat_unless_kept(false);
        assert!(game.ui.chat.recent_lines(10).is_empty());
        assert!(!game.ui.chat.recent.is_empty(), "sent history stays");

        line(game);
        NetworkClientHost::clear_chat(game, true);
        assert!(game.ui.chat.recent_lines(10).is_empty());
        assert!(game.ui.chat.recent.is_empty());
        assert_eq!(*ASKED.lock().unwrap(), [true, false]);
    });
}

#[test]
#[ignore = "daily"]
fn a_relative_teleport_after_a_client_position_write_counts_from_the_servers_position() {
    use horizon_protocol::packets::play::relative as rel;
    use horizon_protocol::player_displacement::{self, Displacement};

    with_client_game(|game| {
        let (_reader, _writer) = connect_menu_test(game);
        spawn_menu_test(game);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in [0, 1] {
            game.world
                .chunks
                .insert((x, 0), Arc::new(horizon_client::chunk::Chunk::empty(x, 0)));
        }
        // The server's first position packet creates the player.
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [8.5, 70.0, 8.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        let start = game.player.as_ref().unwrap().position;
        assert_eq!([start.x, start.y, start.z], [8.5, 70.0, 8.5]);
        // Feet exactly on the top of stone under the destination, and contacts left from
        // where the player was.
        let target = [start.x + 3.0, 70.0, start.z];
        game.world
            .set(
                target[0].floor() as i32,
                69,
                target[2].floor() as i32,
                stone,
            )
            .unwrap();
        {
            let p = game.player.as_mut().unwrap();
            p.ground.on_ground = false;
            p.collision.horizontal = true;
        }

        assert!(<dyn mod_api::ClientHost>::set_local_player_position(
            game, target
        ));
        let p = game.player.as_ref().unwrap();
        assert!(p.ground.on_ground, "ground is found at the destination");
        assert!(!p.collision.horizontal, "the last move's contacts are gone");

        // The server moves the player it has (at `start`) 10 along x, and puts y and z
        // exactly: x lands 10 from where the server had the player, not from the prediction.
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 2,
            position: [10.0, 80.0, 3.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: rel::X,
        }))
        .unwrap();
        let at = game.player.as_ref().unwrap().position;
        assert_eq!([at.x, at.y, at.z], [start.x + 10.0, 80.0, 3.5]);
        assert_eq!(game.previous_position.x, start.x + 10.0);
        assert!(game.remote.as_ref().unwrap().local_position_base.is_none());

        // A move of the mod's, then a displacement of the server's before the report: the
        // server's base moves by the displacement too, and a relative teleport counts from it.
        assert!(<dyn mod_api::ClientHost>::set_local_player_position(
            game,
            [at.x + 4.0, at.y, at.z]
        ));
        // Its acknowledgement may not be deliverable in this fixture; the move is what counts.
        let _ = game.remote_player_displacement(&player_displacement::encode(Displacement {
            sequence: 1,
            delta: [2.0, 0.0, 0.0],
        }));
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 3,
            position: [10.0, 0.0, 0.0],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: rel::X | rel::Y | rel::Z,
        }))
        .unwrap();
        let after = game.player.as_ref().unwrap().position;
        assert_eq!(after.x, at.x + 2.0 + 10.0);

        // A move of the mod's, then the player boards, rides off and gets down before the
        // report: a relative teleport counts from where the player is, not from before the ride.
        game.spawn_entity(40, 40, "minecraft:player", [2.0, 70.0, 3.0], [0.0; 3]);
        assert!(<dyn mod_api::ClientHost>::set_local_player_position(
            game,
            [after.x - 4.0, after.y, after.z]
        ));
        for passengers in [vec![7], vec![]] {
            game.handle_packet(C::SetPassengers(play::SetPassengers {
                vehicle: 40,
                passengers,
            }))
            .unwrap();
        }
        assert!(game.riding.is_none());
        game.player.as_mut().unwrap().position.x = 40.5;
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 4,
            position: [1.0, 0.0, 0.0],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: rel::X | rel::Y | rel::Z,
        }))
        .unwrap();
        assert_eq!(game.player.as_ref().unwrap().position.x, 41.5);
    });
}

#[test]
#[ignore = "daily"]
fn client_menu_contents_synced_fires_once_per_sync_of_the_open_menu() {
    use horizon_protocol::item::Stack;
    use mod_api::{ClientHost, ClientMenuContentsSyncedEvent, Hooks, MenuRef, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::Mutex;

    /// What the listener read through the host while the hook ran: the menu, its state id,
    /// slot 3, slot 4 and the carried stack, as counts.
    type Read = (MenuRef, Option<i32>, Option<u32>, Option<u32>, Option<u32>);
    struct Observe(Arc<Mutex<Vec<Read>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Observe {
        fn client_menu_contents_synced(
            &self,
            host: &mut dyn ClientHost,
            event: &mut ClientMenuContentsSyncedEvent,
        ) {
            let host = &*host;
            let count = |slot| event.menu.slot(host, slot)?.map(|stack| stack.count());
            assert_eq!(event.menu.state_id(host), Some(event.state_id));
            self.0.lock().unwrap().push((
                event.menu,
                event.menu.state_id(host),
                count(3),
                count(4),
                event
                    .menu
                    .carried(host)
                    .flatten()
                    .map(|stack| stack.count()),
            ));
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new(
            "menu_sync_test",
            Box::new(Observe(Arc::clone(&seen))),
        )]
        .into(),
        || {
            with_client_game(|game| {
                let (_reader, _writer) = connect_menu_test(game);
                spawn_menu_test(game);
                let stone = game.item_id("minecraft:stone");
                let chest = game
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:menu")
                    .unwrap()
                    .id("minecraft:generic_9x3")
                    .unwrap();
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container: 7,
                    menu: chest,
                    title: Tag::String("Chest".into()),
                }))
                .unwrap();
                assert!(
                    seen.lock().unwrap().is_empty(),
                    "opening a menu is not a sync"
                );
                // No screen is up: the fixture stays on the level loading screen.
                let open = game.local_client_menu().expect("open chest menu");

                let mut items = vec![None; 27 + 36];
                items[3] = Some(Stack::new(stone, 2));
                game.handle_packet(C::ContainerSetContent(play::ContainerSetContent {
                    container: 7,
                    state: 11,
                    items,
                    carried: Some(Stack::new(stone, 7)),
                }))
                .unwrap();
                game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 7,
                    state: 12,
                    slot: 4,
                    item: Some(Stack::new(stone, 5)),
                }))
                .unwrap();
                // The inventory menu's sync and a window the client does not have are not the
                // open menu's.
                game.handle_packet(C::ContainerSetContent(play::ContainerSetContent {
                    container: 0,
                    state: 40,
                    items: vec![None; 46],
                    carried: None,
                }))
                .unwrap();
                game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 99,
                    state: 41,
                    slot: 0,
                    item: None,
                }))
                .unwrap();

                // Each read inside the hook already sees the packet's own contents: the state id, the
                // slots and the carried stack of the content sync, then the one changed slot.
                assert_eq!(
                    *seen.lock().unwrap(),
                    [
                        (open, Some(11), Some(2), None, Some(7)),
                        (open, Some(12), Some(2), Some(5), Some(7)),
                    ]
                );
                assert_eq!(open.state_id(game), Some(12));
            });
        },
    );
}

/// `ClientHost::client_item_entity_stack` after the server replaces a drawn stack with an empty
/// one: the item is still drawn, and the read says what was sent.
#[test]
#[ignore = "daily"]
fn an_emptied_dropped_item_reads_no_stack() {
    use horizon_protocol::item::Stack;

    with_game(|game| {
        game.options.execution_role = ExecutionRole::Client;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "EmptiedDropTest").unwrap();
        let spawn = overworld_spawn(0, true);
        game.enter_remote_dimension(&spawn, false, Reason::Other);
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        let kind = remote
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:item")
            .unwrap();
        let stone = remote
            .builtin
            .get("minecraft:item")
            .unwrap()
            .id("minecraft:stone")
            .unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 31,
            uuid: 9,
            kind,
            position: [10.0, 64.0, 12.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        let item = game.entity(31).unwrap();
        let mut send = |stack: Option<Stack>| {
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 31,
                values: vec![(8, serializer::ITEM_STACK, Value::Item(stack))],
            }))
            .unwrap();
            let host: &dyn mod_api::ClientHost = game;
            host.client_item_entity_stack(item).map(|s| s.count())
        };
        assert_eq!(send(Some(Stack::new(stone, 5))), Some(5));
        assert_eq!(send(None), None);
    });
}

#[path = "replay_packet_tests.rs"]
mod replay_packet_tests;
