//! The End's exit portal: `ServerPlayer.findRespawnPositionAndUseSpawnBlock`
//! hands the transition the respawn point's angles, so a player out of the
//! End arrives facing the bed it slept in, level; and a respawn point whose
//! block is gone sends NO_RESPAWN_BLOCK_AVAILABLE, which the client says as
//! "You have no home bed or charged anchor".
use super::Trip;
use crate::game::{
    Dim, Game,
    initial_spawn_tests::{generate_floor_but, until},
    lan::LanSettings,
    nether_portal::exit_search_tests::plan_at,
    respawn_anchor::RespawnConfig,
};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig},
};
use horizon_core::geometry::Vec3;
use horizon_core::position::{BlockPos, ChunkPos};
use horizon_protocol::{ids, packets::configuration::ClientInformation};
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

/// A server in the Overworld with a stone floor at y 99 and one guest
/// standing on it: the level the End's exit arrives in.
fn server(resources: &mut Option<Arc<crate::game::Resources>>) -> (Game<'_>, mpsc::Receiver<Out>) {
    let mut game = crate::game::native_machines::tests::server_game(resources);
    light(&mut game, 0);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("forceload add 0 0"));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
    // A bed whose head is at (6, 100, 3), facing north.
    assert!(game.run_command("setblock 6 100 4 red_bed[facing=north,part=foot]"));
    assert!(game.run_command("setblock 6 100 3 red_bed[facing=north,part=head]"));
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
            uuid: 91,
            name: "Exit".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:9".parse().unwrap(),
            expected: false,
        },
        CONN as i32,
        [8.5, 100.0, 8.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    guest.health = 20.0;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    (game, rx)
}

/// The trip an End portal out of the End starts (`start_server_trip` with no
/// plan, then `trip_respawn` with `end_departure`'s point): into the
/// Overworld, whose respawn point is found on arrival.
fn exit_trip(game: &mut Game<'_>) -> Trip {
    let respawn = game.end_departure(CONN).1;
    Trip {
        conn: CONN,
        dim: Dim::Overworld,
        source: Dim::End,
        target: Vec3::new(0.5, 100.0, 0.5),
        end: true,
        plan: None,
        vehicle: None,
        gateway: None,
        respawn,
        // An End portal leaves the respawn block as it is.
        consume: false,
        world_spawn: false,
        missing: None,
        finder: None,
        placed: false,
        hold: false,
        left: Some(Dim::End),
        origin: [0.5, 100.0, 0.5],
        cause: Some("end_portal"),
        with: None,
        gateway_warned: false,
        past_failure: false,
    }
}

/// The events of the GameEvent packets sent to the guest
/// (`ClientboundGameEventPacket`: the event's byte, then a float).
fn game_events(rx: &mpsc::Receiver<Out>) -> Vec<u8> {
    let mut events = Vec::new();
    while let Ok(out) = rx.try_recv() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        };
        for body in bodies {
            let mut r = horizon_protocol::buf::Reader::new(&body);
            if r.varint().ok() == Some(ids::play::clientbound::GAME_EVENT)
                && let Ok(event) = r.u8()
            {
                events.push(event);
            }
        }
    }
    events
}

/// `RespawnPosAngle.of(standUpPosition, pos, 0.0F)`: a bed's or an anchor's
/// respawn point is level, and the player looks at the bed. The player's own
/// pitch (looking straight up) is not carried through the exit.
#[test]
#[ignore = "daily"]
fn the_end_exit_arrives_level_at_the_bed_it_slept_in() {
    let mut resources = None;
    let (mut game, rx) = server(&mut resources);
    // The bed's head, as `setRespawnPosition` keeps it (a bed sets 0 pitch).
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.respawn_elsewhere = Some(("minecraft:overworld".into(), [6, 100, 3], 0.0, 0.0, false));
        g.pitch = 90.0;
        g.yaw = 12.0;
    });
    let trip = exit_trip(&mut game);
    game.server_trips.push(trip);
    game.arrive_server_trips();
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(
        guest.position,
        [7.5, 100.0, 3.5],
        "standing east of the bed, its stand-up spot"
    );
    assert!(
        (guest.yaw - 90.0).abs() < 1.0e-4,
        "facing the bed, not the End's view: {}",
        guest.yaw
    );
    assert_eq!(
        guest.pitch, 0.0,
        "the bed's pitch, not the 90 the player looked up with"
    );
    assert!(
        !game_events(&rx).contains(&0),
        "the bed is still there: no NO_RESPAWN_BLOCK_AVAILABLE"
    );
}

/// `TeleportTransition.missingRespawnBlock`: the Overworld's respawn data
/// angles, and the player is told its spawn block is gone.
#[test]
#[ignore = "daily"]
fn a_gone_bed_at_the_end_exit_sends_no_respawn_block_available() {
    let mut resources = None;
    let (mut game, rx) = server(&mut resources);
    // The bed is broken: the point is still remembered, its block is not there.
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.respawn_elsewhere = Some(("minecraft:overworld".into(), [6, 100, 3], 0.0, 0.0, false));
        g.pitch = 90.0;
        g.yaw = 12.0;
    });
    let air = game
        .pack
        .assets
        .registry
        .default_state("minecraft:air")
        .unwrap();
    game.world.set(6, 100, 3, air).unwrap();
    game.world.set(6, 100, 4, air).unwrap();
    // The Overworld's respawn data, which createDefault and missingRespawnBlock use.
    game.level.world_spawn_angle = [30.0, -25.0];
    let trip = exit_trip(&mut game);
    game.server_trips.push(trip);
    game.arrive_server_trips();
    // The world-spawn trip the missing block queued lands too.
    game.arrive_server_trips();
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert!(
        game_events(&rx).contains(&0),
        "NO_RESPAWN_BLOCK_AVAILABLE says the bed is gone"
    );
    assert_eq!(guest.yaw, 30.0, "the level's spawn yaw");
    assert_eq!(guest.pitch, -25.0, "the level's spawn pitch");
}

/// `TeleportTransition.createDefault`: no respawn point at all, so the shared
/// spawn with the level's respawn data angles, and no message (nothing is
/// missing).
#[test]
#[ignore = "daily"]
fn a_player_with_no_respawn_point_leaves_the_end_facing_the_spawn_angle() {
    let mut resources = None;
    let (mut game, rx) = server(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.pitch = 90.0;
        g.yaw = 12.0;
    });
    game.level.world_spawn_angle = [30.0, -25.0];
    let trip = exit_trip(&mut game);
    game.server_trips.push(trip);
    game.arrive_server_trips();
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    assert_eq!(guest.yaw, 30.0, "the level's spawn yaw");
    assert_eq!(guest.pitch, -25.0, "the level's spawn pitch");
    assert!(
        !game_events(&rx).contains(&0),
        "no respawn point is not a missing one: no NO_RESPAWN_BLOCK_AVAILABLE"
    );
}

/// A respawn and the way out of the End to a point whose chunk cannot be generated, or not lit for
/// a failed one near it, end at the world spawn, as a trip to any other such place does. With that
/// out of reach too the player is sent away. Through a Nether portal they get another exit.
#[test]
#[ignore = "daily"]
fn a_trip_ends_when_chunks_of_its_destination_fail_to_generate() {
    #[derive(Clone, Copy, Debug)]
    enum Way {
        WorldSpawn,
        Bed(i32),
        EndExit(i32),
        Place(i32),
        Nether,
        Reset,
    }
    let spawns = [(1016, true), (1000, false)];
    let chosen = [
        Way::WorldSpawn,
        Way::Bed(968),
        Way::Bed(1000),
        Way::EndExit(1000),
    ];
    let chosen = chosen.map(|way| spawns.map(|(spawn, lands)| (way, spawn, lands)));
    let direct = [
        (Way::Place(1016), 1000, true),
        (Way::Place(1000), 1016, true),
        (Way::Place(1000), 1000, false),
        // The point of a block near the side of a chunk that is there.
        (Way::Bed(1009), 1016, true),
        (Way::Nether, 1050, true),
        // While a level reset looks for the world spawn there is none.
        (Way::Reset, 1000, false),
    ];
    for (way, spawn, lands) in chosen.into_iter().flatten().chain(direct) {
        let mut resources = None;
        let (mut game, _rx) = server(&mut resources);
        let game = &mut game;
        assert!(game.ui.rules.set_string("respawn_radius", "0"));
        game.level.world_spawn = Some([spawn, 64, 1000]);
        generate_floor_but(game, |x, z| (x, z) == (60, 62));
        let bed = |x| RespawnConfig::wrapped(Dim::Overworld, [x, 64, 1000], 0.0, true);
        match way {
            Way::WorldSpawn => game.world_spawn_trip(CONN, None),
            Way::Bed(x) => game.respawn_trip(CONN, bed(x)),
            Way::Nether => {
                // The closest exit portal is in a chunk without light.
                let plan = plan_at(BlockPos::new(1024, 64, 1000));
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(CONN, |g| g.position = [1000.5, 64.0, 1000.5])
                    .unwrap();
                until(game, |g| {
                    g.world.chunks.contains_key(&(62, 62)).then_some(())
                });
                let portal = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:nether_portal");
                for y in 64..67 {
                    game.world.set(1000, y, 1000, portal.unwrap()).unwrap();
                }
                let mut trip = exit_trip(game);
                (trip.end, trip.respawn, trip.plan) = (false, None, Some(plan));
                trip.target = game.arrival_centre(&plan);
                assert_eq!(trip.target.x, 1000.5);
                game.server_trips.push(trip);
            }
            Way::Reset => {
                game.level.world_spawn = None;
                game.spawn = Some(Vec3::new(1000.5, 64.0, 1000.5));
                let mut trip = exit_trip(game);
                trip.target = Vec3::new(1000.5, 64.0, 1000.5);
                (trip.end, trip.respawn) = (false, None);
                game.server_trips.push(trip);
            }
            Way::EndExit(x) | Way::Place(x) => {
                let mut trip = exit_trip(game);
                trip.target = Vec3::new(f64::from(x) + 0.5, 64.0, 1000.5);
                trip.respawn = matches!(way, Way::EndExit(_)).then(|| bed(x));
                trip.end = trip.respawn.is_some();
                game.server_trips.push(trip);
            }
        }
        // They are there already, and their own view loads the place.
        let target = game.server_trips[0].target;
        (game.lan.as_mut().unwrap().hub)
            .update_guest(CONN, |g| g.position = [target.x, target.y, target.z])
            .unwrap();
        until(game, |game| {
            game.arrive_server_trips();
            game.server_trips.is_empty().then_some(())
        });
        let guest = game.lan.as_ref().unwrap().hub.guest(CONN);
        let case = format!("{way:?}, world spawn {spawn}");
        assert_eq!(guest.is_none_or(|g| g.disconnect_pending), !lands, "{case}");
        if let Some(guest) = guest.filter(|_| lands) {
            let [x, y, z] = guest.position;
            match way {
                Way::Nether => assert!((1008.0..1040.0).contains(&x), "{case}: {x} {y} {z}"),
                Way::Bed(1009) => assert_eq!([x, y, z], [1009.5, 64.1, 1000.5], "{case}"),
                _ => assert_eq!([x, y, z], [1016.5, 64.0, 1000.5], "{case}"),
            }
            assert!(game.streaming.is_lit(x as i32 >> 4, 62), "{case}");
        }
    }
}
