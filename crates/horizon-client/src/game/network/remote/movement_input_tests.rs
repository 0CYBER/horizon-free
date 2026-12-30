//! Exercise the real local-player caller and the same listener through both ABIs.
use super::*;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::motion::PlayerMotion;
use mod_api::prelude::ServicesClientHost as _;
use mod_api::{ClientHost, Hooks, ModEntry, MovementInputEvent, MovementInputV2Event};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicUsize, Ordering},
};
use winit::keyboard::KeyCode;

#[path = "../../../../../horizon-mod-wasm/tests/fixture/src/movement.rs"]
mod fixture;

struct Native;
#[mod_api::__subscriptions]
impl Hooks for Native {
    fn movement_input(&self, _: &dyn ClientHost, event: &mut MovementInputEvent) {
        fixture::movement_input(event);
    }
}

fn reset_player(game: &mut Game<'_>, food: i32) {
    let mut player = PlayerMotion::new(game.motion, Vec3::new(8.0, 64.0, 8.0)).unwrap();
    player.client_side = true;
    player.health.food.food = food;
    player.ground.on_ground = true;
    game.player = Some(player);
    game.keys.clear();
    game.using = None;
    let remote = game.remote.as_mut().unwrap();
    remote.health = (20.0, food, 5.0);
    remote.was_sprinting = false;
    remote.last_input = 0;
}

fn connect(game: &mut Game<'_>) -> horizon_protocol::connection::Pipe {
    let (client, server) = horizon_protocol::connection::Pipe::pair();
    game.connect_local(client, "movement-client").unwrap();
    let remote = game.remote.as_mut().unwrap();
    remote.logged_in = true;
    remote.loaded_sent = true;
    remote.entity_id = 42;
    remote.level_load.finish();
    game.screen = Screen::Playing;
    game.streaming
        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(0, 0));
    server
}

fn tick(game: &mut Game<'_>) {
    game.tick_local_player(Vec::new(), Vec3::ZERO, 7, None)
        .unwrap();
}

/// Lights the column `at` stands in, as a server's arrival lights the one it puts a
/// player down in: `connect` lights only the origin, while the remote player tick
/// reaches `Player.tick` only once the player's own column is lit.
fn light_column(game: &mut Game<'_>, at: Vec3) {
    let (cx, cz) = ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
    game.streaming
        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(cx, cz));
}

fn matrix(mods: mod_api::Mods) {
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            let server = connect(game);
            // A direction edit discards a controller's old angle and magnitude.
            let keys = game.mod_movement_keys(Keys {
                analog: Some([0.2, 0.8]),
                ..Keys::default()
            });
            assert!(keys.forward && keys.sprint);
            assert_eq!(keys.direction(), [0.0, 1.0]);
            assert!(keys.analog.is_none());

            // Without a key edit, an independent controller vector remains intact.
            let keys = game.mod_movement_keys(Keys {
                forward: true,
                analog: Some([0.2, 0.8]),
                ..Keys::default()
            });
            assert_eq!(keys.direction(), [0.2, 0.8]);

            // Raw opposites remain distinct; changed keys win over both axes.
            let keys = game.mod_movement_keys(Keys {
                backward: true,
                analog: Some([0.0, -0.7]),
                ..Keys::default()
            });
            assert!(keys.forward && keys.backward && keys.left && keys.right);
            assert_eq!(keys.direction(), [0.0, 0.0]);
            assert!(keys.analog.is_none());

            // Axis-only edits update just the corresponding packet directions.
            let keys = game.mod_movement_keys(Keys {
                left: true,
                ..Keys::default()
            });
            assert_eq!(keys.direction(), [0.25, -0.5]);
            assert!(!keys.forward && keys.backward && keys.left && !keys.right);
            assert!(keys.jump && keys.shift && keys.sprint);
            let keys = game.mod_movement_keys(Keys {
                forward: true,
                backward: true,
                left: true,
                ..Keys::default()
            });
            assert_eq!(keys.direction(), [0.25, 0.0]);
            assert!(
                keys.forward && keys.backward,
                "unchanged axis keeps both keys"
            );

            // Consumer-visible acceptance: no physical input still moves the
            // local player; the final keys and eligible sprint reach the server.
            for food in [0, 6, 7, 20] {
                reset_player(game, food);
                let mut predicted = game.player.as_ref().unwrap().clone();
                tick(game);
                let player = game.player.as_ref().unwrap();
                assert_eq!(player.move_vector, [0.0, 1.0]);
                assert!(
                    player.position.z > 8.0,
                    "injected forward must move, food={food}"
                );
                assert_eq!(player.sprinting, food > 6, "food={food}");
                assert_eq!(game.remote.as_ref().unwrap().last_input, 1 | 64);
                assert_eq!(game.remote.as_ref().unwrap().was_sprinting, food > 6);
                let position = player.position;
                let sprinting = player.sprinting;
                let replay_keys =
                    crate::game::lan_vehicles::input_keys(game.remote.as_ref().unwrap().last_input);
                MotionWorld {
                    entities: &[],
                    player: &mut predicted,
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    health: &game.health_resources,
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    tag_items: None,
                    block_registries: None,
                }
                .replayed_tick(replay_keys, sprinting)
                .unwrap();
                assert_eq!(predicted.move_vector, [0.0, 1.0]);
                assert_eq!(predicted.sprinting, sprinting);
                assert!((predicted.position.z - position.z).abs() < 1.0e-10);
            }

            reset_player(game, 20);
            game.keys.insert(KeyCode::KeyS);
            tick(game);
            assert_eq!(game.player.as_ref().unwrap().move_vector, [0.0, 0.0]);
            assert_eq!(game.player.as_ref().unwrap().position.z, 8.0);
            assert_eq!(game.remote.as_ref().unwrap().last_input, 1 | 2 | 4 | 8 | 64);
            reset_player(game, 20);
            game.keys.insert(KeyCode::KeyA);
            tick(game);
            assert_eq!(game.player.as_ref().unwrap().move_vector, [0.25, -0.5]);
            assert_eq!(
                game.remote.as_ref().unwrap().last_input,
                2 | 4 | 16 | 32 | 64
            );

            // A mod's sprint request still uses the actual player's vanilla
            // crouching and slow-item eligibility, not only the hunger check.
            reset_player(game, 20);
            game.player.as_mut().unwrap().shift_key_down = true;
            game.keys.insert(KeyCode::ShiftLeft);
            tick(game);
            assert!(!game.player.as_ref().unwrap().sprinting);
            reset_player(game, 20);
            game.inventory[0] = Some(horizon_client::items::ItemStack::new("minecraft:apple", 1));
            game.using = Some((0, 0));
            tick(game);
            assert!(!game.player.as_ref().unwrap().sprinting);

            // Subscribed false clears an existing latch and cannot start from
            // a pending double tap. KeyD selects this fixture listener's veto.
            for already_sprinting in [false, true] {
                reset_player(game, 20);
                game.keys.insert(KeyCode::KeyD);
                let player = game.player.as_mut().unwrap();
                player.sprint_input.trigger_time = 5;
                player.set_sprinting(already_sprinting).unwrap();
                game.remote.as_mut().unwrap().was_sprinting = already_sprinting;
                tick(game);
                let player = game.player.as_ref().unwrap();
                assert!(!player.sprinting);
                assert_eq!(player.sprint_input.trigger_time, 0);
                assert!(!game.remote.as_ref().unwrap().was_sprinting);
                assert_eq!(game.remote.as_ref().unwrap().last_input, 1 | 8);
            }
            server.shutdown();
        });
    });
}

/// What [`Editing`] does to the tick's input.
const PASSIVE: u8 = 0;
const PRESS_SPRINT: u8 = 1;
const HOLD_OFF: u8 = 2;

/// A `movement_input_v2` listener that also implements the hook it replaces.
struct Editing {
    does: Arc<AtomicU8>,
    old_calls: Arc<AtomicUsize>,
}
#[mod_api::__subscriptions]
impl Hooks for Editing {
    fn movement_input_v2(&self, _: &dyn ClientHost, event: &mut MovementInputV2Event) {
        assert!(!event.hold_sprint_off);
        match self.does.load(Ordering::Relaxed) {
            PRESS_SPRINT => event.sprint = true,
            HOLD_OFF => event.hold_sprint_off = true,
            _ => {}
        }
    }
    fn movement_input(&self, _: &dyn ClientHost, _: &mut MovementInputEvent) {
        self.old_calls.fetch_add(1, Ordering::Relaxed);
    }
}

/// A `movement_input` listener that only reads.
struct Reading;
#[mod_api::__subscriptions]
impl Hooks for Reading {
    fn movement_input(&self, _: &dyn ClientHost, _: &mut MovementInputEvent) {}
}

fn sprinting(game: &Game<'_>) -> bool {
    game.player.as_ref().unwrap().sprinting
}

/// Presses forward, releases it and presses it again, a tick each.
fn double_tap(game: &mut Game<'_>) {
    reset_player(game, 20);
    game.keys.insert(KeyCode::KeyW);
    tick(game);
    assert!(!sprinting(game), "one press walks");
    game.keys.clear();
    tick(game);
    game.keys.insert(KeyCode::KeyW);
    tick(game);
}

#[test]
#[ignore = "daily"]
fn movement_input_v2_leaves_sprint_to_the_game() {
    let does = Arc::new(AtomicU8::new(PASSIVE));
    let old_calls = Arc::new(AtomicUsize::new(0));
    let editing = Editing {
        does: does.clone(),
        old_calls: old_calls.clone(),
    };
    let mods = vec![ModEntry::new("editing", Box::new(editing))].into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            let server = connect(game);
            double_tap(game);
            assert!(sprinting(game), "vanilla double tap");

            reset_player(game, 20);
            game.keys.insert(KeyCode::KeyW);
            game.keys.insert(KeyCode::ControlLeft);
            tick(game);
            game.keys.remove(&KeyCode::ControlLeft);
            tick(game);
            assert!(sprinting(game), "vanilla latch");

            does.store(HOLD_OFF, Ordering::Relaxed);
            game.keys.insert(KeyCode::ControlLeft);
            tick(game);
            assert!(!sprinting(game), "held off");
            assert_eq!(game.remote.as_ref().unwrap().last_input, 1);
            double_tap(game);
            assert!(!sprinting(game), "no double tap while held off");

            does.store(PRESS_SPRINT, Ordering::Relaxed);
            reset_player(game, 20);
            game.keys.insert(KeyCode::KeyW);
            tick(game);
            assert!(sprinting(game), "a pressed sprint key");
            assert_eq!(game.remote.as_ref().unwrap().last_input, 1 | 64);
            assert_eq!(old_calls.load(Ordering::Relaxed), 0, "replaced");
            server.shutdown();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_movement_input_listener_still_takes_sprint_beside_v2() {
    let editing = Editing {
        does: Arc::new(AtomicU8::new(PASSIVE)),
        old_calls: Arc::default(),
    };
    let mods = vec![
        ModEntry::new("editing", Box::new(editing)),
        ModEntry::new("reading", Box::new(Reading)),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            let server = connect(game);
            double_tap(game);
            assert!(!sprinting(game));
            assert!(mod_api::__private::set_mod_enabled("reading", false));
            double_tap(game);
            assert!(sprinting(game));
            server.shutdown();
        });
    });
}

#[test]
#[ignore = "daily"]
fn native_movement_input_keys_axes_and_sprint() {
    matrix(vec![mod_api::ModEntry::new("movement", Box::new(Native))].into());
}

#[test]
#[ignore = "needs HORIZON_TEST_RESOURCES, HORIZON_WASM_FIXTURE and HORIZON_WASM_STD"]
fn wasm_movement_input_keys_axes_and_sprint() {
    horizon_guest_stack::run_on_guest_stack(|| {
        use horizon_mod_package::manifest::Package;
        use horizon_mod_wasm::{WasmPackage, load};
        let path = std::path::PathBuf::from(std::env::var_os("HORIZON_WASM_FIXTURE").unwrap());
        let manifest = Package::read(&path).unwrap().manifest;
        let info = mod_api::PackageInfo::new(
            manifest.id.clone(),
            manifest.version.clone(),
            mod_api::PackageKind::Code,
            mod_api::Side::Both,
            vec![manifest.id.clone()],
            vec![],
        );
        let loaded = load(
            &std::fs::read(std::env::var_os("HORIZON_WASM_STD").unwrap()).unwrap(),
            vec![WasmPackage {
                manifest,
                module: Package::read_wasm(&path).unwrap(),
            }],
        );
        assert!(loaded.refused.is_empty(), "{:?}", loaded.refused);
        assert_eq!(loaded.manifests().len(), 1);
        loaded.initialize(&[info]).unwrap();
        matrix(loaded.into_mods().into());
    });
}

#[test]
#[ignore = "daily"]
fn movement_input_without_listeners_keeps_vanilla_latch_double_tap_and_controller() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            let server = connect(game);
            let keys = game.mod_movement_keys(Keys {
                forward: true,
                analog: Some([0.2, 0.8]),
                ..Keys::default()
            });
            assert_eq!(keys.direction(), [0.2, 0.8]);
            assert!(!keys.sprint_suppressed);
            reset_player(game, 20);
            game.keys.insert(KeyCode::KeyW);
            game.keys.insert(KeyCode::ControlLeft);
            tick(game);
            assert!(game.player.as_ref().unwrap().sprinting);
            game.keys.remove(&KeyCode::ControlLeft);
            tick(game);
            assert!(game.player.as_ref().unwrap().sprinting, "vanilla latch");
            game.keys.clear();
            tick(game);
            assert!(!game.player.as_ref().unwrap().sprinting);
            reset_player(game, 20);
            game.keys.insert(KeyCode::KeyW);
            tick(game);
            assert!(!game.player.as_ref().unwrap().sprinting);
            game.keys.clear();
            tick(game);
            game.keys.insert(KeyCode::KeyW);
            tick(game);
            assert!(
                game.player.as_ref().unwrap().sprinting,
                "vanilla double tap"
            );
            server.shutdown();
        });
    });
}

#[test]
#[ignore = "daily"]
fn movement_input_disabled_listener_keeps_vanilla_keys() {
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("movement", Box::new(Native))].into(),
        || {
            assert!(mod_api::__private::set_mod_enabled("movement", false));
            with_client_game(|game| {
                let keys = game.mod_movement_keys(Keys {
                    forward: true,
                    analog: Some([0.2, 0.8]),
                    ..Keys::default()
                });
                assert_eq!(keys.direction(), [0.2, 0.8]);
                assert!(!keys.sprint_suppressed);
                assert!(!keys.sprint);
                let keys = game.mod_movement_keys(Keys::default());
                assert_eq!(keys.direction(), [0.0, 0.0]);
                assert!(!keys.forward && !keys.sprint_suppressed);
                assert!(mod_api::__private::set_mod_enabled("movement", true));
                let keys = game.mod_movement_keys(Keys::default());
                assert_eq!(keys.direction(), [0.0, 1.0]);
                assert!(keys.forward && keys.sprint && !keys.sprint_suppressed);
                let keys = game.mod_movement_keys(Keys {
                    right: true,
                    ..Keys::default()
                });
                assert!(keys.forward && keys.right && keys.sprint_suppressed);
                assert!(mod_api::__private::set_mod_enabled("movement", false));
                let keys = game.mod_movement_keys(Keys::default());
                assert_eq!(keys.direction(), [0.0, 0.0]);
                assert!(!keys.forward && !keys.sprint_suppressed);
            });
        },
    );
}

/// `Minecraft.tick`: the player travels before the extending block sweeps it.
/// The server sees the result, not a pre-push move followed by a correction.
#[test]
#[ignore = "daily"]
fn piston_after_travel_reports_the_resolved_move_once() {
    use crate::game::native_client_session::tests::logged_client;
    use horizon_core::{geometry::Direction, position::BlockPos};
    use horizon_protocol::{connection::Connection, packets::play::Serverbound as S};
    use horizon_world::level::pistons::MovingPiston;

    with_client_game(|game| {
        let mut server = Connection::local(logged_client(game));
        server
            .reader
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        local_rotation_tests::finish_login(&mut server);
        let remote = game.remote.as_mut().unwrap();
        remote.loaded_sent = true;
        remote.level_load.finish();
        game.title = None;
        game.screen = Screen::Playing;
        let state = |name| game.pack.assets.registry.default_state(name).unwrap();
        let stone = state("minecraft:stone");
        let slime = state("minecraft:slime_block");
        let moving = state("minecraft:moving_piston");
        let mut chunk = Chunk::empty(0, 0);
        for z in [4, 7, 10, 13] {
            chunk.set(5, 63, z, stone.0);
            chunk.set(5, if z == 13 { 65 } else { 64 }, z, moving.0);
        }
        chunk.set(6, 64, 7, stone.0);
        chunk.set(6, 65, 7, stone.0);
        chunk.set(5, 65, 10, moving.0);
        game.streaming.insert_remote(&mut game.world, chunk);

        let mut trace = Vec::new();
        let half = f64::from(0.3_f32);
        for (z, expected_x, flags, vx) in [
            (4, 5.5 + half + 0.01, 0, 1.0),
            (7, 6.0 - half, 2, 0.0),
            (10, 5.5 + 0.51, 0, 0.0),
            (13, 5.5, 1, 0.0),
        ] {
            let start = Vec3::new(5.5, 64.0, f64::from(z) + 0.5);
            let mut player = PlayerMotion::new(game.motion, start).unwrap();
            player.velocity.y = -0.08;
            player.ground.on_ground = true;
            game.player = Some(player);
            let mut extend = |y, direction, moved_state, progress| {
                game.block_ticks.load_moving_piston(
                    BlockPos::new(5, y, z),
                    MovingPiston {
                        moved_state,
                        direction,
                        extending: true,
                        source: false,
                        progress,
                        progress_o: progress,
                        last_ticked: 0,
                        death_ticks: 0,
                        id: 0,
                    },
                );
            };
            match z {
                10 => {
                    // Different progress: together the two pushes ask for more than 0.51.
                    // Keep the head clear during travel so the player doesn't start crawling.
                    extend(65, Direction::East, stone, 0.0);
                    extend(64, Direction::East, stone, 0.5);
                }
                13 => extend(65, Direction::Down, stone, 0.0),
                _ => extend(64, Direction::East, slime, 0.0),
            }
            game.sync_moving_pistons();
            let age = game.player_model.as_ref().map(|m| m.age);
            game.tick_remote().unwrap();

            let mut moves = Vec::new();
            loop {
                let (id, payload) = server.recv().unwrap();
                match S::decode(id, &payload).unwrap() {
                    S::MovePlayerPos(p) => moves.push(([p.x, p.y, p.z], p.flags)),
                    S::MovePlayerPosRot(p) => moves.push(([p.x, p.y, p.z], p.flags)),
                    S::MovePlayerRot(_) | S::MovePlayerStatus(_) => {
                        panic!("unexpected extra movement for lane {z}")
                    }
                    S::ClientTickEnd(_) => break,
                    _ => {}
                }
            }
            let player = game.player.as_ref().unwrap();
            assert_eq!(game.previous_position, start, "travel origin in lane {z}");
            assert_eq!(moves, [([expected_x, 64.0, start.z], flags)], "lane {z}");
            assert_eq!(player.position.components(), moves[0].0);
            assert_eq!(player.velocity.x, vx, "slime launch in lane {z}");
            // EntityRenderer interpolates from the tick origin to the pushed body.
            // LivingEntity has already animated: a push is not a walking step.
            let model = game.player_model.as_ref().unwrap();
            assert_eq!(model.previous, start, "render origin in lane {z}");
            assert_eq!(
                model.position, player.position,
                "render endpoint in lane {z}"
            );
            assert_eq!(model.limb_position, 0.0, "walk cycle in lane {z}");
            if let Some(age) = age {
                assert_eq!(model.age, age + 1, "one animation tick in lane {z}");
            }
            trace.push((moves[0].0, moves[0].1, player.velocity.x));
        }
        if let Some(path) = std::env::var_os("HORIZON_PLAYER_PISTON_TRACE") {
            std::fs::write(path, serde_json::to_vec(&trace).unwrap()).unwrap();
        }
    });
}

/// Piston A ticks before piston B: A pushes the local player into a boat's old
/// cell, and B pushes that boat away. Interleaving player and non-player bodies
/// per piston in ticker order makes A stop the player at the boat's pre-B edge.
#[test]
#[ignore = "daily"]
fn remote_piston_interleaves_player_and_boat_in_ticker_order() {
    use crate::game::boats::Boat;
    use crate::game::native_client_session::tests::logged_client;
    use horizon_core::{geometry::Direction, position::BlockPos};
    use horizon_protocol::connection::Connection;
    use horizon_world::level::pistons::MovingPiston;

    with_client_game(|game| {
        let mut server = Connection::local(logged_client(game));
        server
            .reader
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        local_rotation_tests::finish_login(&mut server);
        let remote = game.remote.as_mut().unwrap();
        remote.loaded_sent = true;
        remote.level_load.finish();
        game.title = None;
        game.screen = Screen::Playing;

        let state = |name| game.pack.assets.registry.default_state(name).unwrap();
        let stone = state("minecraft:stone");
        let moving = state("minecraft:moving_piston");
        let mut chunk = Chunk::empty(0, 0);
        for x in 5..=8 {
            chunk.set(x, 63, 4, stone.0);
        }
        // Keep the player from stepping up onto the 0.5625-tall boat (step_height = 0.6).
        chunk.set(5, 66, 4, stone.0);
        chunk.set(6, 66, 4, stone.0);
        chunk.set(5, 64, 4, moving.0);
        chunk.set(7, 64, 4, moving.0);
        game.streaming.insert_remote(&mut game.world, chunk);

        let start = Vec3::new(5.5, 64.0, 4.5);
        let mut player = PlayerMotion::new(game.motion, start).unwrap();
        player.velocity.y = -0.08;
        player.ground.on_ground = true;
        game.player = Some(player);

        let boat_start = Vec3::new(6.6, 64.0, 4.5);
        let boat = Boat::new(42, "oak".into(), boat_start, 0.0);
        let boat_min_x = boat.bounds().min_position().x;
        game.boats.push(boat);

        let mut extend = |x| {
            game.block_ticks.load_moving_piston(
                BlockPos::new(x, 64, 4),
                MovingPiston {
                    moved_state: stone,
                    direction: Direction::East,
                    extending: true,
                    source: false,
                    progress: 0.0,
                    progress_o: 0.0,
                    last_ticked: 0,
                    death_ticks: 0,
                    id: 0,
                },
            );
        };
        // Piston A (x=5) ticks before piston B (x=7).
        extend(5);
        extend(7);
        game.sync_moving_pistons();
        game.tick_remote().unwrap();

        let half = f64::from(0.3_f32);
        let player = game.player.as_ref().unwrap();
        assert!(
            (player.position.x - (boat_min_x - half)).abs() < 1e-6,
            "expected player to stop at boat's pre-B edge ({}), got {}",
            boat_min_x - half,
            player.position.x
        );
        assert!(
            player.collision.horizontal,
            "player should record horizontal collision against boat's pre-B cell"
        );
        assert!(
            game.boats[0].position.x > boat_start.x + 0.4,
            "piston B should still push the boat east after piston A, got {}",
            game.boats[0].position.x
        );
    });
}

#[path = "controller_stick_tests.rs"]
mod controller_stick_tests;

#[path = "local_rotation_tests.rs"]
mod local_rotation_tests;

#[path = "player_world_edge_tests.rs"]
mod player_world_edge_tests;

#[path = "player_world_edge_parity_tests.rs"]
mod player_world_edge_parity_tests;

/// Cancels the movement packets while its flag is up.
struct Withhold(Arc<std::sync::atomic::AtomicBool>);
#[mod_api::__subscriptions]
impl Hooks for Withhold {
    fn client_packet_send(
        &self,
        _: &dyn ClientHost,
        event: &mut mod_api::ClientPacketSendEvent<'_>,
    ) -> mod_api::Flow {
        if self.0.load(Ordering::Relaxed) && event.packet.id.path().starts_with("move_player") {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }
}

/// `connect`, with the server's side of the handshake done: until play, no packet leaves.
fn connect_to_play(game: &mut Game<'_>) -> horizon_protocol::connection::Connection {
    let mut server = horizon_protocol::connection::Connection::local(
        crate::game::native_client_session::tests::logged_client(game),
    );
    server
        .reader
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    local_rotation_tests::finish_login(&mut server);
    let remote = game.remote.as_mut().unwrap();
    // What the play login sets: a mod's `send_packet` is refused before it.
    remote.joined = true;
    remote.loaded_sent = true;
    remote.level_load.finish();
    game.screen = Screen::Playing;
    game.streaming
        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(0, 0));
    server
}

#[test]
#[ignore = "daily"]
fn client_sent_movement_is_what_the_server_was_told() {
    let withheld = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mods = vec![ModEntry::new(
        "withhold",
        Box::new(Withhold(withheld.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            assert_eq!(game.client_session().client_sent_movement(), None);
            let server = connect_to_play(game);
            assert_eq!(
                game.client_session().client_sent_movement(),
                None,
                "none sent"
            );

            reset_player(game, 20);
            game.yaw = 30.0;
            game.pitch = 10.0;
            tick(game);
            let player = game.player.as_ref().unwrap();
            let at = player.position;
            let first = game.client_session().client_sent_movement().unwrap();
            assert_eq!(first.position, mod_api::Vec3::new(at.x, at.y, at.z));
            assert_eq!((first.yaw, first.pitch), (30.0, 10.0));
            assert_eq!(first.on_ground, player.ground.on_ground);
            assert!(!first.sneak);

            game.keys.insert(KeyCode::ShiftLeft);
            tick(game);
            assert!(game.client_session().client_sent_movement().unwrap().sneak);

            // A cancelled report never reached the server.
            let before = game.client_session().client_sent_movement().unwrap();
            withheld.store(true, Ordering::Relaxed);
            game.yaw = 75.0;
            tick(game);
            assert_eq!(
                game.client_session().client_sent_movement().unwrap(),
                before
            );
            withheld.store(false, Ordering::Relaxed);

            // A teleport's answer counts, and says nothing about standing.
            let stood = game.client_session().client_sent_movement().unwrap();
            game.handle_packet(C::PlayerPosition(play::PlayerPosition {
                teleport: 1,
                position: [1.5, 70.0, -2.5],
                delta: [0.0; 3],
                yaw: -90.0,
                pitch: 45.0,
                relatives: 0,
            }))
            .unwrap();
            let told = game.client_session().client_sent_movement().unwrap();
            assert_eq!(told.position, mod_api::Vec3::new(1.5, 70.0, -2.5));
            assert_eq!((told.yaw, told.pitch), (-90.0, 45.0));
            assert_eq!(told.on_ground, stood.on_ground);

            // So does a packet a mod sends itself.
            let look = S::MovePlayerRot(play::MovePlayerRot {
                yaw: 12.0,
                pitch: -3.0,
                flags: 0,
            })
            .encode();
            mod_api::prelude::NetworkClientHost::send_packet(
                game,
                mod_api::ServerboundPlayPacket::new(
                    mod_api::Identifier::parse("minecraft:move_player_rot").unwrap(),
                    look[1..].to_vec(),
                ),
            )
            .unwrap();
            let told = game.client_session().client_sent_movement().unwrap();
            assert_eq!(told.position, mod_api::Vec3::new(1.5, 70.0, -2.5));
            assert_eq!((told.yaw, told.pitch, told.on_ground), (12.0, -3.0, false));
            drop(server);
        });
    });
}
