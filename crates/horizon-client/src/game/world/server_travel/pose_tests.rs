//! A player going through a Nether portal is planned with the box of the
//! pose it is in (`Entity.getDimensions(Entity.getPose())` in
//! `NetherPortalBlock.createDimensionTransition` and
//! `PortalShape.getRelativePosition`): a crouching player's 1.5-high box,
//! not the standing 1.8 one. Daily resource test, registered in
//! `tools/ci/ignored-tests/daily-horizon-client-portal-pose-dimensions.txt`.
use super::Dim;
use crate::game::{
    Game, execution_role::ExecutionRole, lan::LanSettings,
    native_entity_refs::tests::with_game_role,
};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    motion::PlayerMotion,
    pose::Pose,
};
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_protocol::packets::configuration::ClientInformation;
use horizon_world::level::portal_travel::FoundRectangle;
use std::sync::{Arc, atomic::AtomicI32};

const CONN: u32 = 12;
/// Feet one block above the entry portal's bottom block, centred in its column.
const FEET: [f64; 3] = [0.5, 101.0, 0.5];

fn light(game: &mut Game<'_>, cx: i32, cz: i32) {
    for x in cx - 2..=cx + 2 {
        for z in cz - 2..=cz + 2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
}

/// A dedicated server with one survival player at `FEET` in the given pose.
fn with_server(pose: Pose, test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    with_game_role(root, ExecutionRole::DedicatedServer, |game| {
        game.options.dedicated = Some(Vec::new());
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        };
        game.lan_host(
            LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                listen: false,
                announce: false,
                lod_distance: 0,
                ..NetConfig::loopback(0, String::new(), 2)
            },
            config,
        )
        .unwrap();
        light(game, 0, 0);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: CONN,
                uuid: 121,
                name: "Owner".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            CONN as i32,
            FEET,
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.health = 20.0;
        let mut motion =
            PlayerMotion::new(game.motion, Vec3::new(FEET[0], FEET[1], FEET[2])).unwrap();
        motion.set_pose(pose).unwrap();
        guest.motion = Some(Box::new(motion));
        guest.sneaking = pose == Pose::Crouching;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        test(game);
    });
}

/// The player crosses the entry portal at (0, 100..102, 0) and its plan is
/// landed in a 1-by-5 exit rectangle whose bottom corner is (10, 20, 10).
/// Its feet are 1 above the entry rectangle's bottom, so
/// `PortalShape.getRelativePosition` gives an up fraction of
/// 1 / (3 - height) of the entry room, and
/// `NetherPortalBlock.createDimensionTransition` places that fraction of
/// the exit room (5 - height) over the exit's bottom:
///
/// - standing (height 1.8): 1/1.2 of 3.2 = 8/3 above y 20,
/// - crouching (height 1.5): 1/1.5 of 3.5 = 7/3 above y 20.
///
/// Planned with the standing box either way, the crouching player would
/// land at the standing height instead.
#[test]
#[ignore = "daily"]
fn a_crouching_player_is_planned_with_its_crouching_box_not_the_standing_one() {
    for (pose, expected_up) in [(Pose::Standing, 8.0 / 3.0), (Pose::Crouching, 7.0 / 3.0)] {
        with_server(pose, |game| {
            let portal = game
                .pack
                .assets
                .registry
                .default_state("minecraft:nether_portal")
                .unwrap();
            for y in 100..=102 {
                game.world.set(0, y, 0, portal).unwrap();
            }
            // `playersNetherPortalDefaultDelay` is 80 ticks for a survival player.
            for _ in 0..120 {
                if game.on_server_trip(CONN) {
                    break;
                }
                game.tick_server_travel();
            }
            assert!(
                game.on_server_trip(CONN),
                "{pose:?}: the portal never took the player"
            );
            let plan = game
                .server_trips
                .iter()
                .find(|trip| trip.conn == CONN)
                .unwrap()
                .plan
                .unwrap();
            assert_eq!(plan.dim, Dim::Nether);

            game.enter_level(Dim::Nether).unwrap();
            light(game, 0, 0);
            game.world.set(10, 20, 10, portal).unwrap();
            let exit = FoundRectangle {
                min_corner: BlockPos::new(10, 20, 10),
                axis1_size: 1,
                axis2_size: 5,
            };
            let (at, _) = game.arrival(&plan, exit);
            // Centred in the 1-wide exit, either way round.
            assert!((at.x - 10.5).abs() < 1.0e-9, "{pose:?}: arrived at {at:?}");
            assert!((at.z - 10.5).abs() < 1.0e-9, "{pose:?}: arrived at {at:?}");
            let expected_y = 20.0 + expected_up;
            assert!(
                (at.y - expected_y).abs() < 1.0e-5,
                "{pose:?}: arrived at y {}, expected {expected_y}",
                at.y
            );
        });
    }
}
