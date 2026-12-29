#![cfg(test)]
//! The guest paths in turns, commands and packets read the execution role:
//! the integrated server thread keeps the launch configuration
//! (`options.dedicated`) too, so that flag alone cannot tell a logical
//! server from a client hosting a world.
use crate::game::{execution_role::ExecutionRole, native_guest_turn_tests::with_guests};
use horizon_client::lan::{Out, PlayerSender};
use horizon_protocol::{
    buf::{Reader, Writer},
    packets::play::{self, Serverbound as S},
};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Gives guest `conn` a new sender and returns what it is sent from now on.
fn listen(game: &mut crate::game::Game<'_>, conn: u32) -> mpsc::Receiver<Out> {
    let (tx, rx) = mpsc::channel();
    let host = game.lan.as_mut().unwrap();
    let i = host.hub.guests.iter().position(|g| g.conn == conn).unwrap();
    host.hub
        .guests
        .update(i, |g| g.sender = PlayerSender::new(tx, Arc::default()));
    rx
}

/// Sets guest `conn`'s permission level and the game's role and launch flag.
fn guest_at(
    game: &mut crate::game::Game<'_>,
    conn: u32,
    role: ExecutionRole,
    dedicated: bool,
    permission: u8,
) {
    game.options.execution_role = role;
    game.options.dedicated = dedicated.then(Vec::new);
    let host = game.lan.as_mut().unwrap();
    let i = host.hub.guests.iter().position(|g| g.conn == conn).unwrap();
    host.hub.guests.update(i, |g| g.permission = permission);
}

/// The completions of `typed` offered to guest `conn`.
fn completions(
    game: &mut crate::game::Game<'_>,
    conn: u32,
    typed: &str,
    rx: &mpsc::Receiver<Out>,
) -> Vec<String> {
    let mut w = Writer::new();
    w.varint(7);
    w.string(typed);
    game.guest_suggestions(conn, &w.data);
    for out in rx.try_iter() {
        let bodies = match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut r = Reader::new(&body);
            if r.varint().unwrap() != horizon_protocol::ids::play::clientbound::COMMAND_SUGGESTIONS
            {
                continue;
            }
            let _id = r.varint().unwrap();
            let _start = r.varint().unwrap();
            let _length = r.varint().unwrap();
            let count = r.count(usize::MAX).unwrap();
            let mut names = Vec::new();
            for _ in 0..count {
                names.push(r.string(32767).unwrap());
                if r.bool().unwrap() {
                    let _ = r.nbt().unwrap();
                }
            }
            return names;
        }
    }
    panic!("no command suggestions packet for `{typed}`");
}

/// A guest turn's block-contact dimension is the level's on a logical
/// server (either role, launch flag or not) and none on a client, and a
/// nested turn restores the outer turn's acting guest and dimension.
#[test]
#[ignore = "daily"]
fn a_guest_turn_contact_dimension_follows_the_execution_role() {
    with_guests(|game| {
        for (role, dedicated, server) in [
            (ExecutionRole::IntegratedServer, false, true),
            (ExecutionRole::DedicatedServer, false, true),
            (ExecutionRole::Client, true, false),
            (ExecutionRole::Client, false, false),
        ] {
            guest_at(game, 12, role, dedicated, 0);
            let dim = game.dim.id();
            let (outer, nested, acting) = game
                .as_guest(12, |game| {
                    let outer = horizon_client::block_contact::current_level();
                    let nested = game.as_guest(13, |game| {
                        (
                            game.lan_acting,
                            horizon_client::block_contact::current_level(),
                        )
                    });
                    (outer, nested, game.lan_acting)
                })
                .expect("guest 12's turn");
            let want = server.then_some(dim);
            assert_eq!(
                outer, want,
                "{role:?} dedicated={dedicated}: the contact dimension in the turn"
            );
            assert_eq!(
                nested,
                Some((Some(13), want)),
                "{role:?} dedicated={dedicated}: the nested turn"
            );
            assert_eq!(acting, Some(12), "{role:?}: the acting guest in its turn");
            assert_eq!(game.lan_acting, None, "{role:?}: restored after the turn");
            assert_eq!(
                horizon_client::block_contact::current_level(),
                None,
                "{role:?}: the contact scope is restored after the turn"
            );
        }
    });
}

/// Guest command admission: a logical server admits at the guest's own
/// level, an integrated hub admits every player at their own level, and a
/// client host admits only while the world allows commands and guests may
/// command — whatever the launch flag says.
#[test]
#[ignore = "daily"]
fn guest_command_admission_follows_the_execution_role() {
    with_guests(|game| {
        game.build_registries();
        // (role, dedicated flag, hub integrated, guest commands, world allows, permission, queued)
        for (role, dedicated, integrated, guest_commands, allow, permission, queued) in [
            (
                ExecutionRole::DedicatedServer,
                false,
                false,
                true,
                false,
                4,
                true,
            ),
            (
                ExecutionRole::IntegratedServer,
                false,
                true,
                false,
                false,
                0,
                true,
            ),
            (
                ExecutionRole::IntegratedServer,
                false,
                true,
                false,
                true,
                4,
                true,
            ),
            (ExecutionRole::Client, true, false, true, false, 4, false),
            (ExecutionRole::Client, false, false, true, true, 0, true),
            (ExecutionRole::Client, false, false, false, true, 4, false),
        ] {
            guest_at(game, 12, role, dedicated, permission);
            game.level.allow_commands = Some(allow);
            let host = game.lan.as_mut().unwrap();
            host.hub.config.integrated = integrated;
            host.settings.guest_commands = guest_commands;
            host.commands.clear();
            game.guest_command(12, "time set day", None);
            let host = game.lan.as_ref().unwrap();
            assert_eq!(
                !host.commands.is_empty(),
                queued,
                "{role:?} dedicated={dedicated} integrated={integrated} \
                 guest_commands={guest_commands} allow={allow} permission={permission}"
            );
            if queued {
                assert_eq!(host.commands.len(), 1, "{role:?}: one queued command");
                assert_eq!(
                    host.commands[0].permission, permission,
                    "{role:?}: the guest's own level, never the host's"
                );
                assert_eq!(host.commands[0].integrated, integrated, "{role:?}");
            }
        }
    });
}

/// A guest's completions name the hub's players on a logical server, and
/// the registries' (local) players only on a client.
#[test]
#[ignore = "daily"]
fn guest_suggestions_select_players_by_the_execution_role() {
    with_guests(|game| {
        game.build_registries();
        let rx = listen(game, 12);
        // This fixture skips the tick that publishes the guests.
        game.lan.as_ref().unwrap().hub.publish_roster();
        for (role, dedicated, local) in [
            (ExecutionRole::IntegratedServer, false, false),
            (ExecutionRole::DedicatedServer, false, false),
            (ExecutionRole::Client, true, true),
            (ExecutionRole::Client, false, true),
        ] {
            guest_at(game, 12, role, dedicated, 4);
            game.ui.registries.players = vec!["StaleLocal".into()];
            let offered = completions(game, 12, "kick ", &rx);
            assert!(
                offered.iter().any(|name| name == "guest13"),
                "{role:?} dedicated={dedicated}: the hub's players are offered: {offered:?}"
            );
            assert_eq!(
                offered.iter().any(|name| name == "StaleLocal"),
                local,
                "{role:?} dedicated={dedicated}: the local registry's players: {offered:?}"
            );
        }
    });
}

/// `/gamerule` feedback reaches the local chat only where there is a local
/// player: on a client that allows commands, never on a logical server
/// (whose guests are told through the hub).
#[test]
#[ignore = "daily"]
fn set_game_rule_local_feedback_follows_the_execution_role() {
    with_guests(|game| {
        game.build_registries();
        game.level.allow_commands = Some(true);
        let mut value = true;
        for (role, dedicated, local) in [
            (ExecutionRole::Client, true, true),
            (ExecutionRole::Client, false, true),
            (ExecutionRole::IntegratedServer, false, false),
            (ExecutionRole::DedicatedServer, false, false),
        ] {
            guest_at(game, 12, role, dedicated, 4);
            value = !value;
            game.chat_capture = Some(Vec::new());
            game.lan_guest_packet(
                12,
                S::SetGameRule(play::SetGameRule {
                    entries: vec![play::SetGameRuleEntry {
                        name: "minecraft:advance_time".into(),
                        value: value.to_string(),
                    }],
                }),
            );
            let lines = game.chat_capture.take().unwrap();
            assert_eq!(
                !lines.is_empty(),
                local,
                "{role:?} dedicated={dedicated}: local lines {lines:?}"
            );
        }
    });
}

/// One server-wide tick sample reaches subscribed guests in both the server hub and a
/// region hub, through the shared roster, with the permission gate applied and the same
/// packet bytes for every subscriber.
#[test]
#[ignore = "daily"]
fn dedicated_tick_samples_reach_region_subscribers_once() {
    use horizon_protocol::packets::play::{
        Clientbound, debug_subscription::DEDICATED_SERVER_TICK_TIME,
    };
    fn samples(rx: &mpsc::Receiver<Out>) -> Vec<(Vec<i64>, i32)> {
        let mut found = Vec::new();
        for out in rx.try_iter() {
            let bodies = match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            };
            for body in bodies {
                let mut r = Reader::new(&body);
                let id = r.varint().unwrap();
                if id != horizon_protocol::ids::play::clientbound::DEBUG_SAMPLE {
                    continue;
                }
                let Clientbound::DebugSample(sample) =
                    Clientbound::decode(id, &body[r.position()..]).unwrap()
                else {
                    panic!("not a debug sample");
                };
                found.push((sample.sample, sample.kind));
            }
        }
        found
    }

    with_guests(|game| {
        let rx12 = listen(game, 12);
        let rx13 = listen(game, 13);
        guest_at(game, 12, ExecutionRole::DedicatedServer, false, 4);
        guest_at(game, 13, ExecutionRole::DedicatedServer, false, 0);
        let host = game.lan.as_mut().unwrap();
        host.hub
            .request_debug_subscriptions(12, &[DEDICATED_SERVER_TICK_TIME]);
        host.hub
            .request_debug_subscriptions(13, &[DEDICATED_SERVER_TICK_TIME]);
        host.hub.publish_roster();
        let mut region = host.hub.region_shell();
        let i = host.hub.guests.iter().position(|g| g.conn == 13).unwrap();
        region.guests.push(host.hub.guests.remove(i));
        region.publish_roster();

        game.emit_dedicated_tick_sample(Instant::now(), Duration::from_millis(5));
        assert_eq!(samples(&rx12).len(), 1);
        assert!(
            samples(&rx13).is_empty(),
            "a region subscriber below permission 2 gets no sample"
        );

        region.guests.update(0, |g| g.permission = 4);
        region.publish_roster();
        game.emit_dedicated_tick_sample(Instant::now(), Duration::from_millis(7));
        let local = samples(&rx12);
        let remote = samples(&rx13);
        assert_eq!(local.len(), 1, "the server-hub subscriber gets one sample");
        assert_eq!(remote.len(), 1, "the region subscriber gets one sample");
        assert_eq!(
            local[0], remote[0],
            "both hubs receive the identical server-wide sample"
        );
        assert_eq!(remote[0].0[1], 7_000_000);
    });
}

/// `DedicatedServer`'s tick-time logger is the remote one: after a logged
/// tick, subscribed connections are sent the sample
/// (`RemoteSampleLogger.useSample`). The integrated server's logger is the
/// local one, and with no subscriber nothing is logged or sent
/// (`isTickTimeLoggingEnabled`).
#[test]
#[ignore = "daily"]
fn dedicated_tick_samples_reach_subscribers_only_on_a_dedicated_server() {
    use horizon_protocol::packets::play::{
        Clientbound, debug_subscription::DEDICATED_SERVER_TICK_TIME,
    };
    with_guests(|game| {
        let rx = listen(game, 12);
        let samples = |rx: &mpsc::Receiver<Out>| -> Vec<(Vec<i64>, i32)> {
            let mut found = Vec::new();
            for out in rx.try_iter() {
                let bodies = match out {
                    Out::Packet(body) => vec![body],
                    Out::Packets(bodies) => bodies,
                    Out::Disconnect(_) => panic!("unexpected disconnect"),
                };
                for body in bodies {
                    let mut r = Reader::new(&body);
                    let id = r.varint().unwrap();
                    if id != horizon_protocol::ids::play::clientbound::DEBUG_SAMPLE {
                        continue;
                    }
                    let decoded = Clientbound::decode(id, &body[r.position()..]).unwrap();
                    let Clientbound::DebugSample(sample) = decoded else {
                        panic!("{decoded:?} is not a debug sample");
                    };
                    found.push((sample.sample, sample.kind));
                }
            }
            found
        };

        // Dedicated, subscribed at permission 4: the logged tick's sample
        // is sent, its method dimension the measured tick span.
        guest_at(game, 12, ExecutionRole::DedicatedServer, false, 4);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .request_debug_subscriptions(12, &[DEDICATED_SERVER_TICK_TIME]);
        game.emit_dedicated_tick_sample(Instant::now(), Duration::from_millis(5));
        let sent = samples(&rx);
        assert_eq!(sent.len(), 1, "one sample packet: {sent:?}");
        assert_eq!(sent[0].1, play::remote_debug_sample_type::TICK_TIME);
        assert_eq!(sent[0].0[1], 5_000_000, "the tick method dimension");
        assert!(sent[0].0[0] >= sent[0].0[1], "full tick covers the method");
        assert_eq!(game.debug_charts.tick_times.len(), 1);

        // Integrated: the logger is local there, so nothing is sent or
        // logged on this path even for a subscriber.
        guest_at(game, 12, ExecutionRole::IntegratedServer, false, 4);
        game.emit_dedicated_tick_sample(Instant::now(), Duration::from_millis(5));
        assert!(samples(&rx).is_empty(), "integrated sends no sample");
        assert_eq!(game.debug_charts.tick_times.len(), 1);

        // Dedicated but unsubscribed: logging is disabled, nothing sent.
        guest_at(game, 12, ExecutionRole::DedicatedServer, false, 4);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .request_debug_subscriptions(12, &[]);
        let unsubscribed = Instant::now();
        game.emit_dedicated_tick_sample(unsubscribed, Duration::from_millis(5));
        assert!(samples(&rx).is_empty(), "no subscriber, no sample");
        assert_eq!(game.debug_charts.tick_times.len(), 1);

        // `logFullTickTime` still advanced its clock for that tick, so the
        // next subscribed sample's full dimension spans 50 ms from it, not
        // the gap since the last logged tick.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .request_debug_subscriptions(12, &[DEDICATED_SERVER_TICK_TIME]);
        game.emit_dedicated_tick_sample(
            unsubscribed + Duration::from_millis(50),
            Duration::from_millis(5),
        );
        let sent = samples(&rx);
        assert_eq!(sent.len(), 1, "one sample packet: {sent:?}");
        assert_eq!(
            sent[0].0[0], 50_000_000,
            "full tick since the unsubscribed tick"
        );
    });
}
