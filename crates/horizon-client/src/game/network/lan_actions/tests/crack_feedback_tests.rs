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

/// Conn 1's dig clock: dig starts stamp `play.dig_start` from `play.game_ticks` and dig
/// feedback measures elapsed ticks from it, so a test that works in ticks since a START
/// sets it directly (the hub's own tick count no longer drives digging).
fn set_game_ticks(game: &mut Game<'_>, ticks: u64) {
    game.lan
        .as_mut()
        .unwrap()
        .play
        .entry(1)
        .or_default()
        .game_ticks = ticks;
}

/// The crack stages a guest was sent.
fn cracks(rx: &mpsc::Receiver<Out>) -> Vec<(i32, [i32; 3], u8)> {
    received(rx)
        .into_iter()
        .filter_map(|packet| match packet {
            C::BlockDestruction(p) => Some((p.id, p.pos, p.progress)),
            _ => None,
        })
        .collect()
}

fn block_updates(rx: &mpsc::Receiver<Out>) -> Vec<[i32; 3]> {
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
            if let C::BlockUpdate(packet) = C::decode(id, reader.rest()).unwrap() {
                result.push(packet.pos);
            }
        }
    }
    result
}

/// One line of the above-build-limit trace the crack-feedback parity harness
/// compares with vanilla (`tools/test_crack_feedback_parity.py`): the
/// corrections' heights, then the destroy clock conn 1's dig last set
/// (`digY`/`digStart`: `destroy_pos`/`dig_start`, retained after a dig ends
/// until the next START sets them, `-1`/`0` before any dig).
fn append_above_limit_trace(line: String) {
    if let Some(path) = std::env::var_os("HORIZON_ABOVE_LIMIT_TRACE") {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        use std::io::Write as _;
        writeln!(file, "{line}").unwrap();
    }
}

fn dig_trace(game: &Game<'_>) -> (i32, i64) {
    match game.lan.as_ref().and_then(|host| host.play.get(&1)) {
        Some(play) => (
            play.destroy_pos.map(|pos| pos[1]).unwrap_or(-1),
            play.dig_start as i64,
        ),
        None => (-1, 0),
    }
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
            set_game_ticks(game, 100);
            game.lan_guest_packet(1, action(0));
            let mut trace = cracks(&receivers[1]);
            assert_eq!(trace, [(1, pos, 0)], "START sends stage zero immediately");
            for tick in 101..=103 {
                set_game_ticks(game, tick);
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
            // An ABORT out of reach with no dig going ends nothing and tells nobody about its block:
            // neither the guest (a block update) nor the players around it (a crack).
            let far = [12, 100, 0];
            game.world.set(far[0], far[1], far[2], stone).unwrap();
            let _ = block_updates(&receivers[0]);
            game.lan_guest_packet(
                1,
                S::PlayerAction(play::PlayerAction {
                    action: 2,
                    pos: far,
                    direction: 1,
                    sequence: 1,
                }),
            );
            assert!(block_updates(&receivers[0]).is_empty(), "far ABORT");
            assert!(cracks(&receivers[1]).is_empty(), "far ABORT");
            // Out of reach, STOP is acknowledged and ignored: the active dig and its
            // START clock stand, so the ABORT that follows still ends that dig (and
            // clears its crack). The guest must be back for the sections below.
            game.lan_guest_packet(1, action(0));
            assert_eq!(cracks(&receivers[1]), [(1, pos, 0)]);
            let dig_start = game.lan.as_ref().unwrap().play[&1].dig_start;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.position = [40.0, 100.0, 0.5]);
            game.lan_guest_packet(1, action(3));
            assert!(cracks(&receivers[1]).is_empty(), "far STOP sends no crack");
            let play = &game.lan.as_ref().unwrap().play[&1];
            assert_eq!(
                play.digging.map(|(dug, _)| dug),
                Some(pos),
                "far STOP keeps the dig"
            );
            assert!(play.mining.is_some(), "far STOP keeps the mining state");
            assert_eq!(
                play.destroy_pos,
                Some(pos),
                "far STOP keeps the clock's block"
            );
            assert_eq!(play.dig_start, dig_start, "far STOP keeps the clock");
            game.lan_guest_packet(1, action(2));
            let far_abort = cracks(&receivers[1]);
            assert_eq!(far_abort, [(1, pos, 255)], "far ABORT clears the kept dig");
            trace.extend(far_abort);
            assert!(game.lan.as_ref().unwrap().play[&1].digging.is_none());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.position = [0.5, 100.0, 0.5]);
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
            set_game_ticks(game, 100);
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

/// `ServerPlayerGameMode.handleBlockBreakAction` tests reach first, then
/// fails a dig above the build limit, sending the block back
/// (`ClientboundBlockUpdatePacket` with the current state) and returning
/// before the action switch: every destroy action from above the limit (in
/// reach) is corrected, starts no dig of its own, and leaves a dig already
/// in progress untouched.
#[test]
#[ignore = "daily"]
fn a_dig_above_the_build_limit_is_sent_back() {
    with_dig_game(
        "above-build-limit",
        &[([0.5, 320.0, 0.5], "minecraft:overworld")],
        |game, receivers, pos, stone| {
            let above = [pos[0], game.world.shape.max_y(), pos[2]];
            let dig = [pos[0], game.world.shape.max_y() - 1, pos[2]];
            let action = |action, at, direction| {
                S::PlayerAction(play::PlayerAction {
                    action,
                    pos: at,
                    direction,
                    sequence: 0,
                })
            };
            set_game_ticks(game, 100);
            // A dig already in progress just below the limit, in reach.
            game.world.set(dig[0], dig[1], dig[2], stone).unwrap();
            game.lan_guest_packet(1, action(0, dig, 1));
            let _ = block_updates(&receivers[0]);
            assert_eq!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .play
                    .get(&1)
                    .and_then(|p| p.digging.map(|(at, _)| at)),
                Some(dig),
                "the in-reach START began a dig below the limit"
            );
            assert_eq!(dig_trace(game), (dig[1], 100));
            for (kind, name) in [(0, "start"), (1, "change"), (3, "stop"), (2, "abort")] {
                game.lan_guest_packet(1, action(kind, above, 1));
                let corrections = block_updates(&receivers[0]);
                assert_eq!(
                    corrections,
                    vec![above],
                    "destroy action {kind} above the build limit"
                );
                assert_eq!(
                    dig_trace(game),
                    (dig[1], 100),
                    "destroy action {kind} above the build limit leaves the dig untouched"
                );
                let heights: Vec<i32> = corrections.iter().map(|at| at[1]).collect();
                let (dig_y, dig_start) = dig_trace(game);
                append_above_limit_trace(format!(
                    "in {name} corrections={heights:?} digY={dig_y} digStart={dig_start}"
                ));
            }
        },
    );
}

/// `handleBlockBreakAction` tests reach before the build limit: an ABORT
/// above the limit from out of reach still ends the dig in progress and is
/// sent no correction (the in-reach correction is the test above).
#[test]
#[ignore = "daily"]
fn an_abort_above_the_build_limit_from_out_of_reach_ends_the_dig_without_a_correction() {
    with_dig_game(
        "above-build-limit-out-of-reach",
        &[([0.5, 100.0, 0.5], "minecraft:overworld")],
        |game, receivers, pos, _stone| {
            let above = [pos[0], game.world.shape.max_y(), pos[2]];
            let action = |action, at| {
                S::PlayerAction(play::PlayerAction {
                    action,
                    pos: at,
                    direction: 1,
                    sequence: 0,
                })
            };
            set_game_ticks(game, 100);
            // Out of reach above the limit: no correction, no dig.
            game.lan_guest_packet(1, action(0, above));
            let corrections = block_updates(&receivers[0]);
            assert!(
                corrections.is_empty(),
                "an out-of-reach START above the build limit is not corrected"
            );
            let heights: Vec<i32> = corrections.iter().map(|at| at[1]).collect();
            let (dig_y, dig_start) = dig_trace(game);
            append_above_limit_trace(format!(
                "out start corrections={heights:?} digY={dig_y} digStart={dig_start}"
            ));
            // A dig in reach, then an ABORT above the limit from out of it:
            // the dig ends and no correction is sent.
            game.lan_guest_packet(1, action(0, pos));
            let _ = block_updates(&receivers[0]);
            assert!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .play
                    .get(&1)
                    .is_some_and(|p| p.digging.is_some()),
                "the in-reach START began a dig"
            );
            game.lan_guest_packet(1, action(2, above));
            let corrections = block_updates(&receivers[0]);
            assert!(
                corrections.is_empty(),
                "an out-of-reach ABORT is not corrected"
            );
            assert!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .play
                    .get(&1)
                    .is_none_or(|p| p.digging.is_none()),
                "the out-of-reach ABORT ended the dig"
            );
            let heights: Vec<i32> = corrections.iter().map(|at| at[1]).collect();
            let (dig_y, dig_start) = dig_trace(game);
            append_above_limit_trace(format!(
                "out abort corrections={heights:?} digY={dig_y} digStart={dig_start}"
            ));
        },
    );
}

/// The packets a guest was sent. A crack packet must decode; other packets that don't are
/// skipped.
fn received(rx: &mpsc::Receiver<Out>) -> Vec<C> {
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
            if id == horizon_protocol::ids::play::clientbound::BLOCK_DESTRUCTION {
                result.push(C::decode(id, reader.rest()).unwrap());
            } else if let Ok(packet) = C::decode(id, reader.rest()) {
                result.push(packet);
            }
        }
    }
    result
}

/// The positions of the digging's level events (2019, 2020) the guests' ticks queued for the
/// players around, taken from the queue.
fn dig_events(game: &mut Game<'_>) -> Vec<[i32; 3]> {
    std::mem::take(&mut game.level_outbox.events)
        .into_iter()
        .filter(|e| matches!(e.kind, 2019 | 2020))
        .map(|e| e.pos)
        .collect()
}

/// A host whose world holds one empty chunk at 0, 0, with `guests` (placed, loaded, on the
/// ground) at these positions and dimensions, as connections 1, 2, ...; `f` gets it, the
/// guests' packets and stone. The scratch world folder goes afterwards.
fn with_crack_host(
    name: &str,
    guests: &[([f64; 3], &str)],
    f: impl FnOnce(&mut Game<'_>, &[mpsc::Receiver<Out>], BlockStateId),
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
    let scratch = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    game.world_root = scratch.clone();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let stone = BlockStateId(
        game.res
            .facts()
            .states
            .iter()
            .position(|f| &*f.name == "minecraft:stone")
            .unwrap() as u32,
    );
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
    f(&mut game, &receivers, stone);
    drop(game);
    std::fs::remove_dir_all(scratch).unwrap();
}

/// horizon-rust/horizon#20790: 26.3's delayed destroy (`ServerPlayerGameMode.tick`) measures its
/// progress from the dig's start tick itself, `getDestroyProgress × (delayedTickStart + 1)`, not
/// from the ticks since. Stone by hand is 1/150 a tick, so a dig started on the player's game
/// tick 99 stands at stage 6 for good, while one started on tick 1000 breaks the next tick, its
/// stage (66) the last crack sent. While a delay stands, the tick runs it in place of the dig's
/// branch: another dig sends no level event 2019 or 2020 and no stage until the block is gone.
#[test]
#[ignore = "daily"]
fn a_delayed_destroy_counts_from_its_start_tick_and_holds_the_digs_events() {
    with_crack_host(
        "delayed-destroy",
        &[
            ([4.5, 100.0, 4.5], "minecraft:overworld"),
            ([8.5, 100.0, 4.5], "minecraft:overworld"),
        ],
        |game, receivers, stone| {
            for x in 0..=10 {
                for z in 0..=10 {
                    game.world.set(x, 99, z, stone).unwrap();
                }
            }
            let (standing, other, quick) = ([6, 100, 4], [2, 100, 4], [4, 100, 6]);
            for pos in [standing, other, quick] {
                game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
            }
            let action = |action, pos| {
                S::PlayerAction(play::PlayerAction {
                    action,
                    pos,
                    direction: 1,
                    sequence: 1,
                })
            };
            let air = |game: &Game<'_>, pos: [i32; 3]| {
                game.res
                    .facts()
                    .is_air(game.world.block(pos[0], pos[1], pos[2]))
            };
            // A START and its STOP on the same tick: 1/150 of the dig, short of 70 %.
            set_game_ticks(game, 99);
            game.lan_guest_packet(1, action(0, standing));
            game.lan_guest_packet(1, action(3, standing));
            assert_eq!(cracks(&receivers[1]), [(1, standing, 0)]);
            // Tick 100: 100/150 is stage 6, under 1: the block stays, then and later.
            game.tick_guests();
            assert_eq!(cracks(&receivers[1]), [(1, standing, 6)]);
            for _ in 0..3 {
                game.tick_guests();
            }
            assert!(!air(game, standing), "a product under 1 never breaks");
            assert!(cracks(&receivers[1]).is_empty());
            // Another dig while the delay stands: its START's stage goes, its ticks send nothing.
            // The START's stage is `lastSentState` now, which both share, so the delay's stage 6
            // goes once more.
            let _ = dig_events(game);
            game.lan_guest_packet(1, action(0, other));
            for _ in 0..4 {
                game.tick_guests();
            }
            assert_eq!(cracks(&receivers[1]), [(1, other, 0), (1, standing, 6)]);
            assert!(dig_events(game).is_empty());
            // The delayed block gone, its tick ends the delay; the dig's events come back after.
            let air_state = BlockStateId(
                game.res
                    .facts()
                    .states
                    .iter()
                    .position(|f| &*f.name == "minecraft:air")
                    .unwrap() as u32,
            );
            game.world
                .set(standing[0], standing[1], standing[2], air_state)
                .unwrap();
            game.tick_guests();
            assert!(dig_events(game).is_empty());
            game.tick_guests();
            assert_eq!(dig_events(game), [other]);
            game.lan_guest_packet(1, action(2, other));
            let _ = cracks(&receivers[1]);
            // Started on tick 1000: 1001/150 is past 1, the next tick breaks the block.
            set_game_ticks(game, 1000);
            game.lan_guest_packet(1, action(0, quick));
            game.lan_guest_packet(1, action(3, quick));
            assert_eq!(cracks(&receivers[1]), [(1, quick, 0)]);
            assert!(!air(game, quick));
            game.tick_guests();
            assert!(air(game, quick), "the first delayed tick breaks it");
            assert_eq!(cracks(&receivers[1]), [(1, quick, 66)]);
        },
    );
}

/// `ServerLevel.destroyBlockProgress`: a breaker who is not the guest being
/// dug for (a mob, here id 777) reaches only players strictly within 32
/// blocks of the block (`distSqr < 1024.0`), never the 64-block radius other
/// broadcasts use, and never the breaker itself.
#[test]
#[ignore = "daily"]
fn a_mob_breakers_crack_reaches_only_guests_within_32_blocks() {
    with_dig_game(
        "host-crack-range",
        &[
            ([0.5, 100.0, 0.5], "minecraft:overworld"),
            ([31.999, 100.0, 0.0], "minecraft:overworld"),
            ([32.0, 100.0, 0.0], "minecraft:overworld"),
            ([40.0, 100.0, 0.0], "minecraft:overworld"),
        ],
        |game, receivers, pos, _| {
            game.server_destroy_block_progress(777, pos, 5);
            assert_eq!(cracks(&receivers[0]), [(777, pos, 5)]);
            assert_eq!(
                cracks(&receivers[1]),
                [(777, pos, 5)],
                "31.999 blocks is within 32"
            );
            assert!(
                cracks(&receivers[2]).is_empty(),
                "exactly 32 blocks is out: the test is strict (< 1024.0)"
            );
            assert!(
                cracks(&receivers[3]).is_empty(),
                "40 blocks is out, though a 64-block broadcast would reach it"
            );
            // The breaker (guest conn 1, entity id 1) is left out, as
            // `ServerLevel.destroyBlockProgress` leaves out `id` itself.
            game.server_destroy_block_progress(1, pos, 6);
            assert!(
                cracks(&receivers[0]).is_empty(),
                "the breaker gets no crack of its own"
            );
            assert_eq!(cracks(&receivers[1]), [(1, pos, 6)]);
            assert!(cracks(&receivers[2]).is_empty());
            assert!(cracks(&receivers[3]).is_empty());
        },
    );
}

/// horizon-rust/horizon#23151: `ServerPlayerGameMode.tick()` keeps an already-started survival dig
/// on its feedback-only progress path when the guest turns creative mid-dig (never taking the local
/// creative instant-break tick branch) until `STOP` finishes it; a fresh creative `START` still
/// breaks immediately and leaves no armed dig behind.
#[test]
#[ignore = "daily"]
fn a_guest_turning_creative_mid_dig_keeps_started_dig_until_stop() {
    with_crack_host(
        "creative-mid-dig",
        &[
            ([4.5, 100.0, 4.5], "minecraft:overworld"),
            ([8.5, 100.0, 4.5], "minecraft:overworld"),
        ],
        |game, receivers, stone| {
            for x in 0..=10 {
                for z in 0..=10 {
                    game.world.set(x, 99, z, stone).unwrap();
                }
            }
            let (mid_dig, fresh) = ([6, 100, 4], [2, 100, 4]);
            for pos in [mid_dig, fresh] {
                game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
            }
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inventory[0] = Some(ItemStack::new("minecraft:diamond_pickaxe", 1));
            });
            let action = |action, pos| {
                S::PlayerAction(play::PlayerAction {
                    action,
                    pos,
                    direction: 1,
                    sequence: 1,
                })
            };
            let is_air = |game: &Game<'_>, pos: [i32; 3]| {
                game.res
                    .facts()
                    .is_air(game.world.block(pos[0], pos[1], pos[2]))
            };

            // Start a survival dig on stone (diamond pickaxe: 8/45 per tick -> >= 70% after 4 ticks,
            // >= 100% after 6 ticks).
            set_game_ticks(game, 100);
            game.lan_guest_packet(1, action(0, mid_dig));
            assert!(!is_air(game, mid_dig));
            assert_eq!(cracks(&receivers[1]), [(1, mid_dig, 1)]);

            // Switch the guest to creative mid-dig and tick past 100% progress.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.change_game_mode(1));
            let _ = dig_events(game);
            for _ in 0..6 {
                game.tick_guests();
                assert!(
                    !is_air(game, mid_dig),
                    "creative tick must not break an already-started survival dig"
                );
            }
            let play = game.lan.as_ref().unwrap().play.get(&1).unwrap();
            assert_eq!(play.digging, Some((mid_dig, [0, 1, 0])));
            assert!(play.mining.is_some());
            assert!(
                !cracks(&receivers[1]).is_empty(),
                "feedback-only ticks should still emit crack stages"
            );
            assert_eq!(dig_events(game), [mid_dig; 6]);

            // STOP finishes the started dig cleanly and clears the crack and dig state.
            game.lan_guest_packet(1, action(3, mid_dig));
            assert!(is_air(game, mid_dig), "STOP must break the started dig");
            assert_eq!(cracks(&receivers[1]), [(1, mid_dig, 255)]);
            let play = game.lan.as_ref().unwrap().play.get(&1).unwrap();
            assert!(play.digging.is_none());
            assert!(play.mining.is_none());

            // A fresh creative START breaks immediately and leaves no armed dig behind.
            game.lan_guest_packet(1, action(0, fresh));
            assert!(
                is_air(game, fresh),
                "fresh creative START breaks immediately"
            );
            let play = game.lan.as_ref().unwrap().play.get(&1).unwrap();
            assert!(play.digging.is_none());
            assert!(play.mining.is_none());

            // Replacing the block and ticking must not re-break it.
            game.world.set(fresh[0], fresh[1], fresh[2], stone).unwrap();
            game.tick_guests();
            assert!(
                !is_air(game, fresh),
                "no stale dig should remain armed after a creative START"
            );
        },
    );
}

/// The live STOP path for `world_interaction`: the packets go to the hub's arrival record and to
/// `guest_stop_digging`, which judges a STOP before it knows whether the block breaks.
#[test]
#[ignore = "daily"]
fn an_early_stop_is_flagged_and_an_honest_dig_is_not() {
    with_dig_game(
        "fast-break",
        &[([0.5, 101.0, 0.5], "minecraft:overworld")],
        |game, _, pos, stone| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_anticheat(horizon_anticheat::Config {
                log: String::new(),
                ..Default::default()
            });
            // Stone with a wooden pickaxe: 2 / 1.5 / 30 a tick, 23 ticks.
            hub.guests.update(0, |g| {
                g.inventory[0] = Some(ItemStack::new("minecraft:wooden_pickaxe", 1));
            });
            let mut now = 100;
            // Digs for `server` ticks with `client` tick ends heard, and gives the level the dig
            // added and whether the server took the STOP as a break.
            let mut dig = |game: &mut Game<'_>, server: u64, client: u64, lands: bool| {
                now += 100;
                game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
                let level = |game: &Game<'_>| {
                    let hub = &game.lan.as_ref().unwrap().hub;
                    let ac = hub.anticheat.as_deref().unwrap();
                    let check = horizon_anticheat::Check::WorldInteraction;
                    let at = ac.now_ms(hub.ticks);
                    hub.guests[0].anticheat.vl_at(&ac.config, check, at)
                };
                let send = |game: &mut Game<'_>, tick, action| {
                    let hub = &mut game.lan.as_mut().unwrap().hub;
                    hub.ticks = tick;
                    hub.anticheat_dig_packet(0, action, pos);
                    set_game_ticks(game, tick);
                    game.lan_guest_packet(
                        1,
                        S::PlayerAction(play::PlayerAction {
                            action,
                            pos,
                            direction: 1,
                            sequence: 1,
                        }),
                    );
                };
                let ground = |game: &mut Game<'_>, on_ground| {
                    let hub = &mut game.lan.as_mut().unwrap().hub;
                    hub.guests.update(0, |g| g.on_ground = on_ground);
                };
                ground(game, true);
                send(game, now, 0);
                let before = level(game);
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    for _ in 0..client {
                        g.anticheat.digs.tick_end();
                    }
                });
                ground(game, lands);
                send(game, now + server, 3);
                let broke = game.world.block(pos[0], pos[1], pos[2]) != stone;
                game.lan.as_mut().unwrap().play.get_mut(&1).unwrap().delayed = None;
                (level(game) > before, broke)
            };
            assert_eq!(
                dig(game, 1, 1, true),
                (true, false),
                "early, left to finish"
            );
            assert_eq!(dig(game, 23, 23, true), (false, true), "an honest break");
            assert_eq!(dig(game, 16, 16, true), (false, true), "accepted at 70 %");
            assert_eq!(dig(game, 0, 23, true), (false, false), "one burst");
        },
    );
}

/// `nuker` counts each block the player's digging removed once, whichever way it broke, by the
/// client's ticks: those of a lag spike's backlog are one a tick.
#[test]
#[ignore = "daily"]
fn every_block_a_dig_removes_counts_once_toward_the_nuker() {
    with_dig_game(
        "nuker",
        &[([0.5, 101.0, 0.5], "minecraft:overworld")],
        |game, _, [x, y, z], stone| {
            let pickaxe = |game: &mut Game<'_>, item: &str| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.guests.update(0, |g| {
                    g.inventory[0] = Some(ItemStack::new(item, 1));
                    g.on_ground = true;
                });
            };
            let grass = game.res.facts().states.iter();
            let grass = grass
                .clone()
                .position(|f| &*f.name == "minecraft:short_grass");
            let grass = BlockStateId(grass.unwrap() as u32);
            let mut now = 100;
            // Digs three stones for 16 ticks each to 70 %, and (`instant`) grass broken by its
            // START; every break in one client tick, or one a client tick. Gives the level.
            let mut level = |game: &mut Game<'_>, stones: i32, instant: bool, apart: bool| {
                now += 100;
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .set_anticheat(horizon_anticheat::Config {
                        log: String::new(),
                        ..Default::default()
                    });
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.anticheat = Default::default();
                    g.anticheat.handled_ticks = 1;
                });
                pickaxe(game, "minecraft:wooden_pickaxe");
                let send = |game: &mut Game<'_>, action, pos| {
                    game.lan_guest_packet(
                        1,
                        S::PlayerAction(play::PlayerAction {
                            action,
                            pos,
                            direction: 1,
                            sequence: 1,
                        }),
                    );
                };
                let tick_end = |game: &mut Game<'_>| {
                    let hub = &mut game.lan.as_mut().unwrap().hub;
                    hub.guests.update(0, |g| g.anticheat.handled_ticks += 1);
                };
                let mut broken = 0;
                for n in 0..stones {
                    let pos = [x + n, y, z];
                    game.world.set(pos[0], pos[1], pos[2], stone).unwrap();
                    set_game_ticks(game, now);
                    send(game, 0, pos);
                    set_game_ticks(game, now + 23);
                    send(game, 3, pos);
                    broken += i32::from(game.world.block(pos[0], pos[1], pos[2]) != stone);
                    if apart {
                        tick_end(game);
                    }
                }
                assert_eq!(broken, stones);
                if instant {
                    let pos = [x, y, z + 1];
                    game.world.set(pos[0], pos[1] - 1, pos[2], stone).unwrap();
                    game.world.set(pos[0], pos[1], pos[2], grass).unwrap();
                    send(game, 0, pos);
                    tick_end(game);
                    game.tick_guests();
                    assert_ne!(game.world.block(pos[0], pos[1], pos[2]), grass);
                }
                let hub = &game.lan.as_ref().unwrap().hub;
                let ac = hub.anticheat.as_deref().unwrap();
                let check = horizon_anticheat::Check::WorldInteraction;
                let at = ac.now_ms(hub.ticks);
                hub.guests[0].anticheat.vl_at(&ac.config, check, at)
            };
            assert_eq!(level(game, 2, false, false), 0.0);
            assert!(level(game, 3, false, false) > 0.0);
            assert!(
                level(game, 2, true, false) > 0.0,
                "the START's break counts"
            );
            assert_eq!(level(game, 1, true, false), 0.0, "and once");
            assert_eq!(level(game, 3, true, true), 0.0, "one a client tick");
            // A mod or a rule kept the block: nothing broke, however often it is dug.
            assert_eq!(level(game, 2, false, false), 0.0);
            game.world.set(x, y, z, stone).unwrap();
            for _ in 0..5 {
                game.guest_dug_out(1, [x, y, z], stone, false);
            }
            let hub = &game.lan.as_ref().unwrap().hub;
            let config = &hub.anticheat.as_deref().unwrap().config;
            let check = horizon_anticheat::Check::WorldInteraction;
            assert_eq!(hub.guests[0].anticheat.vl_at(config, check, 0.0), 0.0);
        },
    );
}

#[test]
#[ignore = "daily"]
fn substituted_snow_bricks_break_on_start_alone() {
    #[derive(Clone, Default)]
    struct Snow(std::sync::Arc<std::sync::Mutex<Events>>);
    #[derive(Default)]
    struct Events {
        harvest: Vec<u32>,
        speed: Vec<u32>,
        vanilla: Vec<f32>,
        slow: bool,
    }
    #[mod_api::horizon_part]
    impl mod_api::BlockPart for Snow {
        fn destroy_progress(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::DestroyProgressEvent,
        ) -> Option<f32> {
            self.0.lock().unwrap().vanilla.push(event.vanilla);
            None
        }
    }
    struct SnowMod(Snow);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SnowMod {
        fn player_harvest_check(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::PlayerHarvestCheckEvent,
        ) {
            self.0.0.lock().unwrap().harvest.push(event.state);
        }
        fn player_break_speed(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::PlayerBreakSpeedEvent,
        ) -> mod_api::Flow {
            let mut events = self.0.0.lock().unwrap();
            events.speed.push(event.state);
            if events.slow {
                event.new_speed = 2.0;
            }
            mod_api::Flow::Continue
        }
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let key = r.block_key("minecraft:snow_bricks");
            r.block_part(key, self.0.clone());
        }
    }
    let snow_part = Snow::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "snow-progress",
        Box::new(SnowMod(snow_part.clone())),
    )]
    .into();
    crate::entry::install_client_hooks();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        with_dig_game(
            "snow-bricks",
            &[([0.5, 101.0, 0.5], "minecraft:overworld")],
            |game, _, pos, _| {
                crate::game::native_entity_refs::tests::resolve_parts(game).unwrap();
                // The fixture inserted guest 1 directly. Reserve its id before loot spawns.
                game.next_entity = game.next_entity.max(2);
                let snow = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:snow_bricks")
                    .unwrap();
                let wall = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:snow_brick_wall")
                    .unwrap();
                game.world.set(0, 100, 0, snow).unwrap();
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.inventory[g.selected] = Some(horizon_client::items::ItemStack::new(
                        "minecraft:diamond_shovel",
                        1,
                    ));
                });
                game.tick_guests();
                // The same shovel cannot instantly mine real snow bricks or the
                // diorite wall shown in place of a snow brick wall.
                let real = game.as_guest(1, |g| g.destroy_progress(pos)).unwrap();
                assert!(real < 1.0);
                game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                    g.sender.older_client = Some(horizon_protocol::adapter::ServerVersion::V26_3);
                });
                game.world.set(0, 100, 0, wall).unwrap();
                assert!(game.as_guest(1, |g| g.destroy_progress(pos)).unwrap() < 1.0);
                game.world.set(0, 100, 0, snow).unwrap();
                *snow_part.0.lock().unwrap() = Events {
                    slow: true,
                    ..Default::default()
                };
                let slowed = game.as_guest(1, |g| g.destroy_progress(pos)).unwrap();
                {
                    let mut events = snow_part.0.lock().unwrap();
                    assert_eq!(events.harvest, [snow.0]);
                    assert_eq!(events.speed, [snow.0]);
                    assert_eq!(events.vanilla, [2.0 / 0.6 / 30.0]);
                    assert_eq!(slowed, 2.0 / 0.2 / 30.0);
                    *events = Events::default();
                }
                game.lan_guest_packet(
                    1,
                    S::PlayerAction(play::PlayerAction {
                        action: 0,
                        pos,
                        direction: 1,
                        sequence: 1,
                    }),
                );
                game.tick_guests();
                assert_eq!(snow_part.0.lock().unwrap().vanilla.last(), Some(&real));
                assert!(game.res.facts().is_air(game.world.block(0, 100, 0)));
            },
        );
    });
}
