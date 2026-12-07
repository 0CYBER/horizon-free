#![cfg(test)]
use super::*;
use crate::game::{Audio, Options, Progress, Settings, load_resources};
use horizon_client::{
    chunk::Chunk,
    lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig},
};
use horizon_protocol::packets::configuration::ClientInformation;
use horizon_world::registry::BlockStateId;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn observer(conn: u32, position: [f64; 3], dimension: &str) -> (Guest, mpsc::Receiver<Out>) {
    let (tx, rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn,
            uuid: u128::from(conn),
            name: format!("Crack{conn}"),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        conn as i32,
        position,
        2,
    );
    guest.placed = true;
    guest.loaded = true;
    guest.dimension = dimension.into();
    guest.on_ground = true;
    (guest, rx)
}

fn cracks(rx: &mpsc::Receiver<Out>) -> Vec<(i32, [i32; 3], u8)> {
    let mut result = Vec::new();
    for out in rx.try_iter() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let C::BlockDestruction(packet) = C::decode(id, reader.rest()).unwrap() {
                result.push((packet.id, packet.pos, packet.progress));
            }
        }
    }
    result
}

/// A LAN host with a stone block at `[0, 100, 0]` and `guests` joined (conn 1 first), its
/// world in a scratch folder removed afterwards.
fn with_dig_game(
    name: &str,
    guests: &[([f64; 3], &str)],
    test: impl FnOnce(&mut Game<'_>, &[mpsc::Receiver<Out>], [i32; 3], BlockStateId),
) {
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
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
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
    let scratch = std::env::temp_dir().join(format!(
        "horizon-crack-feedback-{name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.world_root = scratch.clone();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let pos = [0, 100, 0];
    let stone = BlockStateId(
        game.res
            .facts()
            .states
            .iter()
            .position(|f| &*f.name == "minecraft:stone")
            .unwrap() as u32,
    );
    game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
    game.lan_host(
        super::super::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, "crack-test".into(), 6)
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
            max_players: 6,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let mut receivers = Vec::new();
    for (index, &(position, dimension)) in guests.iter().enumerate() {
        let (guest, rx) = observer(index as u32 + 1, position, dimension);
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        receivers.push(rx);
    }
    test(&mut game, &receivers, pos, stone);
    drop(game);
    std::fs::remove_dir_all(scratch).unwrap();
}

/// Exercise actual packet handling, dig feedback, and encoded observer packets without
/// starting a listener, a server loop, a window, or audio output.
#[test]
#[ignore = "daily"]
fn crack_packets_follow_start_clock_and_strict_observer_radius() {
    with_dig_game(
        "observers",
        &[
            ([0.5, 100.0, 0.5], "minecraft:overworld"),
            ([31.999, 100.0, 0.0], "minecraft:overworld"),
            ([32.0, 100.0, 0.0], "minecraft:overworld"),
            ([40.0, 100.0, 0.0], "minecraft:overworld"),
            ([0.0, 100.0, 0.0], "minecraft:the_nether"),
        ],
        |game, receivers, pos, stone| {
            let action = |action| {
                S::PlayerAction(play::PlayerAction {
                    action,
                    pos,
                    direction: 1,
                    sequence: 1,
                })
            };
            game.lan.as_mut().unwrap().hub.ticks = 100;
            game.lan_guest_packet(1, action(0));
            let mut trace = cracks(&receivers[1]);
            assert_eq!(trace, [(1, pos, 0)], "START sends stage zero immediately");
            for tick in 101..=103 {
                game.lan.as_mut().unwrap().hub.ticks = tick;
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.inventory[0] =
                        (tick != 102).then(|| ItemStack::new("minecraft:diamond_pickaxe", 1))
                });
                game.as_guest(1, |g| {
                    g.forced_hit = Some(Hit {
                        inside: false,
                        pos,
                        face: [0, 1, 0],
                        point: [0.5, 100.5, 0.5],
                    });
                    g.tick_mining().unwrap();
                    g.forced_hit = None;
                });
                game.guest_dig_feedback(1);
                game.guest_dig_feedback(1);
            }
            // Stone: hand 1/1.5/100; diamond pickaxe 8/1.5/30. Each tick
            // recomputes current speed against elapsed START time, rather than summing it.
            let ticks = cracks(&receivers[1]);
            assert_eq!(ticks, [(1, pos, 3), (1, pos, 0), (1, pos, 7)]);
            trace.extend(ticks);
            game.lan_guest_packet(1, action(3));
            let stop = cracks(&receivers[1]);
            assert_eq!(stop, [(1, pos, 255)], "accepted STOP clears the crack");
            trace.extend(stop);
            game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.inventory[0] = None);
            game.lan_guest_packet(1, action(0));
            game.lan_guest_packet(1, action(2));
            let abort = cracks(&receivers[1]);
            assert_eq!(
                abort,
                [(1, pos, 0), (1, pos, 255)],
                "ABORT clears the crack"
            );
            trace.extend(abort);
            // A restricted START must not publish the previous dig's mining state for
            // a different target, nor replace its START clock.
            game.lan_guest_packet(1, action(0));
            assert_eq!(cracks(&receivers[1]), [(1, pos, 0)]);
            let start = game.lan.as_ref().unwrap().play[&1].dig_start;
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.game_mode = 2;
                g.abilities.update_for_mode(2);
            });
            let other = [1, 100, 0];
            game.world.set(other[0], other[1], other[2], stone).unwrap();
            game.lan_guest_packet(
                1,
                S::PlayerAction(play::PlayerAction {
                    action: 0,
                    pos: other,
                    direction: 1,
                    sequence: 2,
                }),
            );
            assert!(cracks(&receivers[1]).is_empty());
            assert_eq!(
                game.lan.as_ref().unwrap().play[&1]
                    .digging
                    .map(|(pos, _)| pos),
                Some(pos)
            );
            assert_eq!(game.lan.as_ref().unwrap().play[&1].dig_start, start);
            game.lan_guest_packet(1, action(2));
            assert_eq!(cracks(&receivers[1]), [(1, pos, 255)]);
            game.lan_guest_packet(1, action(0));
            assert!(cracks(&receivers[1]).is_empty(), "fresh restricted START");
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.game_mode = 1;
                g.abilities.update_for_mode(1);
            });
            game.lan_guest_packet(1, action(0));
            assert!(cracks(&receivers[1]).is_empty(), "creative START");
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.game_mode = 0;
                g.abilities.update_for_mode(0);
            });
            let torch = BlockStateId(
                game.res
                    .facts()
                    .states
                    .iter()
                    .position(|f| &*f.name == "minecraft:torch")
                    .unwrap() as u32,
            );
            game.world.set(pos[0], pos[1], pos[2], torch).unwrap();
            game.lan_guest_packet(1, action(0));
            assert!(cracks(&receivers[1]).is_empty(), "instant START");
            for (index, rx) in receivers.iter().enumerate() {
                assert!(
                    cracks(rx).is_empty(),
                    "unexpected crack for observer {index}"
                );
            }
            if let Some(path) = std::env::var_os("HORIZON_CRACK_TRACE") {
                let stages: Vec<_> = trace.iter().map(|(_, _, stage)| *stage).collect();
                std::fs::write(path, serde_json::to_vec(&stages).unwrap()).unwrap();
            }
        },
    );
}

/// The face each 2019/2020 level event names, for one receiver.
fn dig_event_faces(rx: &mpsc::Receiver<Out>) -> Vec<i32> {
    let mut result = Vec::new();
    for out in rx.try_iter() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let C::LevelEvent(packet) = C::decode(id, reader.rest()).unwrap()
                && matches!(packet.kind, 2019 | 2020)
            {
                result.push(packet.data);
            }
        }
    }
    result
}

/// #20765: `ServerPlayerGameMode.handleBlockBreakAction` takes CHANGE_DESTROY_DIRECTION's face
/// as the dig's `destroyDirection`, and `tick` names it in every 2019/2020 event; one from
/// out of reach changes nothing.
#[test]
#[ignore = "daily"]
fn a_dig_cracks_off_the_face_the_client_turned_to() {
    with_dig_game(
        "direction",
        &[
            ([0.5, 101.0, 0.5], "minecraft:overworld"),
            ([20.0, 100.0, 0.0], "minecraft:overworld"),
        ],
        |game, receivers, pos, _| {
            let action = |action, pos, direction| {
                S::PlayerAction(play::PlayerAction {
                    action,
                    pos,
                    direction,
                    sequence: 0,
                })
            };
            let tick = |game: &mut Game<'_>| {
                let host = game.lan.as_mut().unwrap();
                host.hub.ticks += 1;
                game.tick_guests();
                game.lan_flush_effects();
            };
            // Bare-handed stone: 100 ticks of digging, far more than this test runs.
            game.lan.as_mut().unwrap().hub.ticks = 100;
            game.lan_guest_packet(1, action(0, pos, 1));
            tick(game);
            assert_eq!(dig_event_faces(&receivers[1]), [1], "START's face: up");
            game.lan_guest_packet(1, action(1, pos, 2));
            tick(game);
            tick(game);
            assert_eq!(dig_event_faces(&receivers[1]), [2, 2], "turned north");
            assert_eq!(dig_event_faces(&receivers[0]), [1, 2, 2], "the digger too");
            // Out of reach: handleBlockBreakAction returns before the switch.
            game.lan_guest_packet(1, action(1, [0, 100, 40], 5));
            tick(game);
            assert_eq!(dig_event_faces(&receivers[1]), [2]);
        },
    );
}
