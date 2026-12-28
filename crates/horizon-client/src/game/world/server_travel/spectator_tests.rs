//! A spectator watching through a player who changes level goes with them
//! (`Entity.teleportSpectators` from `ServerPlayer.teleport`) and gets its own
//! view back there (#20693). Daily resource tests, registered in
//! `tools/ci/ignored-tests/daily-horizon-client-spectators-follow.txt`.
use super::Dim;
use crate::game::{Game, lan::LanSettings};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

const PLAYER: u32 = 7;
const SPECTATOR: u32 = 8;

fn light(game: &mut Game<'_>, cx: i32, cz: i32) {
    for x in cx - 2..=cx + 2 {
        for z in cz - 2..=cz + 2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
}

fn guest(conn: u32, name: &str, tx: mpsc::Sender<horizon_client::lan::Out>) -> Guest {
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid: u128::from(conn),
            name: name.into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:7".parse().unwrap(),
            expected: false,
        },
        conn as i32,
        [0.5, 100.0, 0.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    guest.health = 20.0;
    guest
}

/// A server in the Overworld with a survival player at the origin and a
/// spectator watching through them.
fn with_watched_player(test: impl FnOnce(&mut Game<'_>)) {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    light(&mut game, 0, 0);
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
            ..NetConfig::loopback(0, String::new(), 2)
        },
        config,
    )
    .unwrap();
    let (tx, _rx) = mpsc::channel();
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.guests.push(guest(PLAYER, "Alice", tx.clone()));
    let mut spectator = guest(SPECTATOR, "Bob", tx);
    spectator.game_mode = horizon_client::lan::guest::SPECTATOR;
    hub.guests.push(spectator);
    game.guest_set_camera(1, Some(PLAYER as i32));
    assert!(game.cmds.guest_cameras.contains_key(&SPECTATOR));
    test(&mut game);
}

fn guest_of<'g>(game: &'g Game<'_>, conn: u32) -> &'g Guest {
    let host = game.lan.as_ref().unwrap();
    host.hub.guests.iter().find(|g| g.conn == conn).unwrap()
}

/// `/execute in minecraft:the_nether run tp Alice 10.5 70 -20.5 90 0`: the
/// spectator is in the Nether at the same point, facing the same way, with
/// its own camera.
#[test]
#[ignore = "daily"]
fn a_spectator_follows_the_player_it_watches_through_a_teleport_into_another_level() {
    with_watched_player(|game| {
        game.level_teleports.push(super::LevelTeleport {
            conn: PLAYER,
            dim: Dim::Nether,
            from: None,
            at: [10.5, 70.0, -20.5],
            rotation: Some([90.0, 0.0]),
            vehicle: None,
            hurt: None,
        });
        game.run_level_teleports();
        let spectator = guest_of(game, SPECTATOR);
        assert_eq!(spectator.dimension, "minecraft:the_nether");
        assert_eq!(spectator.position, [10.5, 70.0, -20.5]);
        assert_eq!(spectator.yaw, 90.0);
        assert!(!game.cmds.guest_cameras.contains_key(&SPECTATOR));
    });
}

/// Through an End portal: the spectator waits with the player and lands
/// where the player lands, on the End's platform.
#[test]
#[ignore = "daily"]
fn a_spectator_lands_where_the_player_it_watches_lands_through_a_portal() {
    with_watched_player(|game| {
        game.start_server_trip(PLAYER, Dim::End, None, false);
        assert_eq!(guest_of(game, SPECTATOR).dimension, "minecraft:the_end");
        assert!(!game.cmds.guest_cameras.contains_key(&SPECTATOR));
        let home = game.dim;
        game.enter_level(Dim::End).unwrap();
        let at = game
            .server_trips
            .iter()
            .find(|trip| trip.conn == PLAYER)
            .unwrap()
            .target;
        light(game, (at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
        for _ in 0..20 {
            if !game.on_server_trip(PLAYER) && !game.on_server_trip(SPECTATOR) {
                break;
            }
            game.tick_server_travel();
        }
        assert!(
            !game.on_server_trip(SPECTATOR),
            "the spectator never landed"
        );
        assert!(!game.on_server_trip(PLAYER), "the player never landed");
        let player = guest_of(game, PLAYER);
        let (landed, yaw) = (player.position, player.yaw);
        let spectator = guest_of(game, SPECTATOR);
        assert_eq!(spectator.position, landed);
        assert_eq!(spectator.yaw, yaw);
        game.enter_level(home).unwrap();
    });
}
