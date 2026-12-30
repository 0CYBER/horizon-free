//! `LevelData.RespawnData` at a respawn: the world spawn keeps its angle and
//! its level (`findRespawnDimension`), and `Level.getWorldBorderAdjustedRespawnData`
//! pulls it inside the world border.
use crate::game::{Dim, Game, lan::LanSettings};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig},
};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

const CONN: u32 = 9;

fn light(game: &mut Game<'_>, around: i32) {
    for x in around - 2..=around + 2 {
        for z in around - 2..=around + 2 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
}

/// A server with one dead guest in the Overworld, without a point of its own.
fn server<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
) -> (Game<'a>, mpsc::Receiver<Out>) {
    let mut game = crate::game::native_machines::tests::server_game(resources);
    // The world spawn's level is opened for a respawn into it.
    let scratch = std::env::temp_dir().join(format!("horizon-respawn-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    game.world_root = scratch;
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
        HubConfig {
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
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: CONN,
            uuid: 99,
            name: "RespawnData".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:9".parse().unwrap(),
            expected: false,
        },
        CONN as i32,
        [0.5, 100.0, 0.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    guest.health = 0.0;
    guest.dead = true;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    (game, rx)
}

fn guest<'a, 'b>(game: &'a Game<'b>) -> &'a Guest {
    &game.lan.as_ref().unwrap().hub.guests[0]
}

/// `TeleportTransition.createDefault`: the respawn data's yaw and pitch.
#[test]
#[ignore = "daily"]
fn a_respawn_at_the_world_spawn_faces_the_saved_angle() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = Some([0, 64, 0]);
    game.level.world_spawn_angle = [180.0, 20.0];
    light(&mut game, 0);
    game.guest_respawn(CONN);
    assert_eq!(
        [guest(&game).yaw, guest(&game).pitch],
        [180.0, 20.0],
        "faces it at once"
    );
    game.tick_server_travel();
    assert_eq!(
        [guest(&game).yaw, guest(&game).pitch],
        [180.0, 20.0],
        "and on arrival"
    );
}

/// `findRespawnDimension`: the world spawn's own level.
#[test]
#[ignore = "daily"]
fn a_world_spawn_set_in_the_nether_respawns_the_guest_there() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = None;
    game.as_console(|game| {
        assert!(game.run_command("execute in minecraft:the_nether run setworldspawn 0 64 0"));
    });
    game.guest_respawn(CONN);
    assert_eq!(guest(&game).dimension, "minecraft:the_nether");
    let trip = game.server_trips.iter().find(|t| t.is(CONN));
    assert_eq!(
        trip.map(|t| t.dim),
        Some(Dim::Nether),
        "the trip follows it"
    );
}

/// `Level.getWorldBorderAdjustedRespawnData`: a spawn outside the border
/// respawns at the border's centre, not at its own column.
#[test]
#[ignore = "daily"]
fn a_world_spawn_outside_the_border_respawns_inside_it() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = Some([0, 64, 0]);
    game.border.set_center([500.0, 500.0]);
    game.border.set_size(10.0);
    light(&mut game, 500);
    game.guest_respawn(CONN);
    game.tick_server_travel();
    let at = guest(&game).position;
    assert!(game.border.contains(at[0], at[2]), "inside: {at:?}");
    assert_eq!((at[0], at[2]), (500.5, 500.5), "the border's centre column");
}

#[test]
#[ignore = "daily"]
fn an_overworld_bed_takes_precedence_over_a_nether_world_spawn() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.options.dedicated = None;
    game.level.world_spawn_dimension = Some("minecraft:the_nether".into());
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.respawn_elsewhere = Some(("minecraft:overworld".into(), [0, 64, 0], 0.0, 0.0, false));
    });
    game.guest_respawn(CONN);
    assert_eq!(guest(&game).dimension, "minecraft:overworld");
}

#[test]
#[ignore = "daily"]
fn a_stored_point_without_a_block_stays_in_the_overworld() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = Some([0, 64, 0]);
    game.level.world_spawn_dimension = Some("minecraft:the_nether".into());
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.spawn = Some([0.5, 64.0, 0.5]);
    });
    game.guest_respawn(CONN);
    assert_eq!(
        guest(&game).dimension,
        "minecraft:overworld",
        "the stored point is the Overworld's"
    );
}

#[test]
#[ignore = "daily"]
fn a_missing_bed_faces_the_world_spawn_angle() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.options.dedicated = None;
    game.level.world_spawn = Some([1000, 64, 1000]);
    game.level.world_spawn_angle = [180.0, 20.0];
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.respawn_elsewhere = Some(("minecraft:overworld".into(), [0, 64, 0], 0.0, 0.0, false));
    });
    light(&mut game, 0);
    game.guest_respawn(CONN);
    // The bed's trip resolves on arrival (the missing block's trip to the
    // world spawn faces its angle), as a dedicated respawn always has.
    game.tick_server_travel();
    assert_eq!([guest(&game).yaw, guest(&game).pitch], [180.0, 20.0]);
}

#[test]
#[ignore = "daily"]
fn a_nether_spawn_search_starts_below_the_roof() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.enter_level(Dim::Nether).unwrap();
    light(&mut game, 0);
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let bedrock = registry.default_state("minecraft:bedrock").unwrap();
    game.world.set(0, 63, 0, stone).unwrap();
    game.world.set(0, 127, 0, bedrock).unwrap();
    game.as_console(|game| assert!(game.run_command("gamerule respawn_radius 0")));
    let at = game.search_spawn([0, 64, 0], &mut None).unwrap();
    assert_eq!([at.x, at.y, at.z], [0.5, 64.0, 0.5]);
}

#[test]
#[ignore = "daily"]
fn a_guest_from_another_level_uses_the_destination_border() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.level.world_spawn = Some([0, 64, 0]);
    game.border.set_center([500.0, 500.0]);
    game.border.set_size(10.0);
    light(&mut game, 31);
    game.enter_level(Dim::Nether).unwrap();
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.dimension = Dim::Nether.id().into();
    });
    game.guest_respawn(CONN);
    let at = guest(&game).position;
    assert_eq!(
        (at[0], at[2]),
        (500.5, 500.5),
        "loads the destination column"
    );
    game.enter_level(Dim::Overworld).unwrap();
    game.tick_server_travel();
    let at = guest(&game).position;
    assert_eq!((at[0], at[2]), (500.5, 500.5));
    assert!(!game.on_server_trip(CONN), "the search completed");
}

/// `PrepareSpawnTask.start`: a player new to the world is searched a place
/// from the stored world spawn (`overworldData().getRespawnData()`), even
/// outside the border, while `PlayerList.sendLevelInfo` tells them the
/// border-adjusted one (`level.getRespawnData()`).
#[test]
#[ignore = "daily"]
fn a_new_guest_starts_at_the_stored_spawn_outside_the_border() {
    use horizon_protocol::packets::play::Clientbound;
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    let scratch = std::env::temp_dir().join(format!("horizon-new-guest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    game.world_root = scratch;
    game.level.world_spawn = Some([0, 64, 0]);
    game.border.set_center([500.0, 500.0]);
    game.border.set_size(10.0);
    // The 7x7 around the spawn chunk the placement waits for.
    for x in -3..=3 {
        for z in -3..=3 {
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(x, z));
        }
    }
    let shared = &game.lan.as_ref().unwrap().hub.lan.shared;
    let conn = shared.next_id().unwrap();
    let (tx, rx) = mpsc::channel();
    shared
        .events
        .send(horizon_client::lan::NetEvent::Joined(Box::new(Joined {
            conn,
            uuid: 4242,
            name: "NewGuest".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:10".parse().unwrap(),
            expected: false,
        })))
        .unwrap();
    let placed = |game: &Game<'_>| {
        game.lan
            .as_ref()
            .unwrap()
            .hub
            .guest(conn)
            .filter(|g| g.placed)
            .map(|g| g.position)
    };
    for _ in 0..5 {
        if placed(&game).is_some() {
            break;
        }
        game.tick_lan(false);
    }
    let at = placed(&game).expect("the new guest is placed");
    assert!(
        (at[0] - 0.5).abs() <= 1.0 && (at[2] - 0.5).abs() <= 1.0,
        "around the stored spawn, outside the border: {at:?}"
    );
    let mut spawn_info = Vec::new();
    for out in rx.try_iter() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => Vec::new(),
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(Clientbound::SetDefaultSpawnPosition(p)) =
                Clientbound::decode(id, reader.rest())
            {
                spawn_info.push((p.pos.pos[0], p.pos.pos[2]));
            }
        }
    }
    assert_eq!(
        spawn_info.first(),
        Some(&(500, 500)),
        "the join's spawn info is the border-adjusted spawn"
    );
}
