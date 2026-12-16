//! `/perf start|stop` (PerfCommand, dedicated servers only, owners):
//! a recording that begins with the next tick, stops only at the tick's
//! end (`ActiveMetricsRecorder.end()`'s kill switch, `endTick`'s finish)
//! — by `/perf stop` or its ten seconds — reports the run to the source
//! that started it on that source's own channel, and saves
//! `debug/profiling/<date>-<level>-<version>.zip` named by
//! `FileUtil.findAvailableName`. Both literals answer 0.
use super::*;
use crate::game::native_machines::tests::server_game;
use horizon_client::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::{configuration::ClientInformation, play::Clientbound};
use serde_json::Value;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use std::time::{Duration, Instant};

/// A game on a dedicated server's tree (`Commands.includeDedicated`).
fn dedicated_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> Game<'a> {
    let mut game = server_game(resources);
    game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    game.build_registries();
    game.set_allow_commands(true);
    game
}

/// One dedicated command at `permission`, parsed off the dedicated tree
/// (the process-wide one stays integrated for the other tests).
fn run_dedicated(game: &mut Game<'_>, command: &str, permission: u8) -> R<i32> {
    let dispatcher = horizon_client::command::vanilla::build_for(false, true);
    game.ui.registries.permission = permission;
    let parsed = dispatcher.parse(command, &game.ui.registries);
    let (ctx, _) = parsed.executable().expect("a dedicated command");
    let (root, ctx) = (parsed.context.clone(), ctx.clone());
    game.run_chain(&root, &ctx)
}

fn keys(game: &mut Game<'_>) -> Vec<Option<String>> {
    game.chat_capture
        .as_ref()
        .unwrap()
        .iter()
        .map(|l| l.translation_key().map(str::to_owned))
        .collect()
}

fn profiling_dir() -> std::path::PathBuf {
    std::env::current_dir().unwrap().join("debug/profiling")
}

/// The zip `saveResults` wrote, named by its `reportSaved` line in the
/// capture: its entries, with the file taken back out of
/// `debug/profiling` so the run leaves nothing behind.
fn take_report(game: &Game<'_>) -> (String, Vec<String>) {
    let line = game
        .chat_capture
        .as_ref()
        .unwrap()
        .iter()
        .find(|l| l.translation_key() == Some("commands.perf.reportSaved"))
        .expect("a reportSaved line");
    let name = line.component()["with"][0]["text"]
        .as_str()
        .expect("the report name")
        .to_owned();
    let path = profiling_dir().join(&name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    std::fs::remove_file(&path).ok();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let names = (0..zip.len())
        .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    (name, names)
}

/// The report name out of a console log line
/// (`System chat: Created debug report in <name>`), taken back out of
/// `debug/profiling`.
fn take_report_from_log(lines: &[String]) -> String {
    let line = lines
        .iter()
        .find(|l| l.contains("Created debug report in "))
        .unwrap_or_else(|| panic!("no report line in {lines:?}"));
    let name = line.rsplit("in ").next().unwrap().trim().to_owned();
    std::fs::remove_file(profiling_dir().join(&name)).ok();
    name
}

/// Starts a recording from the console (`console_broadcast` set, as
/// `console_line_telling` sets it) and ticks it active.
fn console_start(game: &mut Game<'_>) {
    let inform = game.console_broadcast.replace(true);
    let started = run_dedicated(game, "perf start", 4);
    game.console_broadcast = inform;
    assert_eq!(started.unwrap(), 0);
    game.tick_command_extras();
    assert!(game.cmds.perf.is_some());
}

#[test]
#[ignore = "daily"]
fn start_then_stop_reports_the_run_and_saves_the_zip() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.chat_capture = Some(Vec::new());
    assert_eq!(run_dedicated(&mut game, "perf start", 4).unwrap(), 0);
    assert_eq!(keys(&mut game), [Some("commands.perf.started".to_owned())]);
    // `willStartRecordingMetrics`: nothing is recording until the tick,
    // and a stop before it fails while the pending start stands.
    assert!(game.cmds.perf.is_none() && game.cmds.perf_delay.is_some());
    let err = run_dedicated(&mut game, "perf stop", 4).unwrap_err();
    assert_eq!(
        err.message.translation_key(),
        Some("commands.perf.notRunning")
    );
    assert!(game.cmds.perf_delay.is_some(), "the pending start stands");
    game.tick_command_extras();
    assert!(game.cmds.perf.is_some());
    // `end()` only sets the kill switch: no lines yet, still recording.
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    assert_eq!(keys(&mut game), [Some("commands.perf.started".to_owned())]);
    game.tick_command_extras();
    let seen = keys(&mut game);
    assert!(
        seen.contains(&Some("commands.perf.stopped".to_owned())),
        "{seen:?}"
    );
    assert!(game.cmds.perf.is_none());
    let (name, entries) = take_report(&game);
    // `findAvailableName` sanitizes first: the version's dot is an
    // underscore, and no other dot than the extension's survives.
    assert!(name.contains("-26_3.zip") && !name.contains("26.3"), "{name}");
    assert_eq!(name.matches('.').count(), 1, "{name}");
    assert_eq!(entries, ["system.txt", "metrics.json"]);
}

#[test]
#[ignore = "daily"]
fn a_second_start_while_recording_fails() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.chat_capture = Some(Vec::new());
    assert_eq!(run_dedicated(&mut game, "perf start", 4).unwrap(), 0);
    game.tick_command_extras();
    let err = run_dedicated(&mut game, "perf start", 4).unwrap_err();
    assert_eq!(
        err.message.translation_key(),
        Some("commands.perf.alreadyRunning")
    );
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    game.tick_command_extras();
    take_report(&game);
}

/// Between `/perf stop` and the tick's end the recording is still
/// active: a same-tick `/perf start` fails alreadyRunning and a second
/// stop answers 0 again; one finish then tells the run once.
#[test]
#[ignore = "daily"]
fn same_tick_stop_then_start_fails_and_double_stop_answers_zero() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.chat_capture = Some(Vec::new());
    assert_eq!(run_dedicated(&mut game, "perf start", 4).unwrap(), 0);
    game.tick_command_extras();
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    let err = run_dedicated(&mut game, "perf start", 4).unwrap_err();
    assert_eq!(
        err.message.translation_key(),
        Some("commands.perf.alreadyRunning")
    );
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    game.tick_command_extras();
    let seen = keys(&mut game);
    assert_eq!(
        seen.iter()
            .filter(|k| *k == &Some("commands.perf.stopped".to_owned()))
            .count(),
        1,
        "{seen:?}"
    );
    take_report(&game);
}

#[test]
#[ignore = "daily"]
fn stop_without_a_recording_fails() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.chat_capture = Some(Vec::new());
    let err = run_dedicated(&mut game, "perf stop", 4).unwrap_err();
    assert_eq!(
        err.message.translation_key(),
        Some("commands.perf.notRunning")
    );
}

#[test]
#[ignore = "daily"]
fn the_recording_ends_itself_after_ten_seconds() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.chat_capture = Some(Vec::new());
    assert_eq!(run_dedicated(&mut game, "perf start", 4).unwrap(), 0);
    game.tick_command_extras();
    game.cmds.perf.as_mut().unwrap().started = Instant::now() - Duration::from_secs(11);
    game.tick_command_extras();
    assert!(game.cmds.perf.is_none(), "the deadline ended it");
    let seen = keys(&mut game);
    assert!(
        seen.contains(&Some("commands.perf.stopped".to_owned())),
        "{seen:?}"
    );
    take_report(&game);
    let err = run_dedicated(&mut game, "perf stop", 4).unwrap_err();
    assert_eq!(
        err.message.translation_key(),
        Some("commands.perf.notRunning")
    );
}

/// `FileUtil.findAvailableName`'s counter is ` (n)`, space and parens:
/// with the plain name taken, the report gains it. The plain names are
/// taken between the stop and the finish tick that saves (the stamp is
/// UTC, as `filename_date_time` makes it), for the next few seconds so
/// a boundary crossing stays covered; a retry covers a parallel test
/// taking the counter first.
#[test]
#[ignore = "daily"]
fn the_report_name_takes_vanillas_counter_suffix() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.chat_capture = Some(Vec::new());
    let mut name = String::new();
    for _ in 0..5 {
        assert_eq!(run_dedicated(&mut game, "perf start", 4).unwrap(), 0);
        game.tick_command_extras();
        assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
        let dir = profiling_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let mut taken = Vec::new();
        for ahead in 0..4 {
            // `filename_date_time`'s `HH.mm.ss`, sanitized by
            // `findAvailableName` to underscores like every other dot.
            let stamp = (chrono::Utc::now() + chrono::Duration::seconds(ahead))
                .format("%Y-%m-%d_%H_%M_%S");
            let path = dir.join(format!("{stamp}-{}-26_3.zip", game.level.name));
            std::fs::write(&path, b"").unwrap();
            taken.push(path);
        }
        game.tick_command_extras();
        let (reported, _) = take_report(&game);
        for path in &taken {
            std::fs::remove_file(path).ok();
        }
        name = reported;
        if name.contains(" (") {
            break;
        }
    }
    assert!(
        name.contains(" (") && name.ends_with(".zip"),
        "the taken name gains vanilla's ` (n)` counter: {name}"
    );
}

/// A console-started recording's tick-end lines reach the console log:
/// no command is running at the tick's end to carry them, so the finish
/// logs them itself, stopped line and report line alike.
#[test]
#[ignore = "daily"]
fn a_console_starts_tick_end_lines_reach_the_console_log_on_stop() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    console_start(&mut game);
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    let lines = crate::game::dedicated::capture_log(|| game.tick_command_extras());
    assert!(
        lines
            .iter()
            .any(|l| l.contains("System chat: Stopped performance profiling")),
        "{lines:?}"
    );
    let name = take_report_from_log(&lines);
    assert!(name.contains("-26_3.zip"), "{name}");
}

/// The same at the ten-second deadline, with no `/perf stop` at all.
#[test]
#[ignore = "daily"]
fn a_console_starts_tick_end_lines_reach_the_console_log_on_timeout() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    console_start(&mut game);
    game.cmds.perf.as_mut().unwrap().started = Instant::now() - Duration::from_secs(11);
    let lines = crate::game::dedicated::capture_log(|| game.tick_command_extras());
    assert!(game.cmds.perf.is_none(), "the deadline ended it");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("System chat: Stopped performance profiling")),
        "{lines:?}"
    );
    take_report_from_log(&lines);
}

/// A player-started recording's tick-end lines reach the player's chat
/// (the capture standing in for it here), not the console log.
#[test]
#[ignore = "daily"]
fn a_player_starts_tick_end_lines_reach_the_player() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5))
            .unwrap(),
    );
    game.chat_capture = Some(Vec::new());
    assert_eq!(run_dedicated(&mut game, "perf start", 4).unwrap(), 0);
    game.tick_command_extras();
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    game.tick_command_extras();
    let seen = keys(&mut game);
    assert!(
        seen.contains(&Some("commands.perf.stopped".to_owned())),
        "{seen:?}"
    );
    take_report(&game);
}

/// A dedicated server with the given owner guests on it, on the
/// dedicated tree: whose connections its `/perf` lines must arrive on.
fn dedicated_server_with_guests<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
    guests: &[(u32, &str)],
) -> (Game<'a>, Vec<mpsc::Receiver<Out>>) {
    let mut game = dedicated_game(resources);
    game.ui.dispatcher = crate::game::chat::SessionDispatcher(Arc::new(
        horizon_client::command::vanilla::build_for(false, true),
    ));
    game.lan_host(
        crate::game::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "perf-command".into(), 4)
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
            max_players: 4,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let mut receivers = Vec::new();
    for &(conn, name) in guests {
        let (tx, rx) = mpsc::channel();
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
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            1000 + conn as i32,
            [8.5, 200.0, 8.5],
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.permission = 4;
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        receivers.push(rx);
    }
    (game, receivers)
}

/// [`dedicated_server_with_guests`] with the one guest (conn 2) most tests use.
fn dedicated_server_with_guest<'a>(
    resources: &'a mut Option<Arc<crate::game::Resources>>,
) -> (Game<'a>, mpsc::Receiver<Out>) {
    let (game, mut receivers) = dedicated_server_with_guests(resources, &[(2, "PerfGuest")]);
    (game, receivers.pop().unwrap())
}

/// The system-chat lines the guest's connection was sent, decoded.
fn guest_chats(rx: &mpsc::Receiver<Out>) -> Vec<Value> {
    let mut lines = Vec::new();
    for sent in rx.try_iter() {
        let bodies = match sent {
            Out::Packet(p) => vec![p],
            Out::Packets(p) => p,
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Clientbound::SystemChat(p) = Clientbound::decode(id, reader.rest()).unwrap() {
                lines.push(horizon_client::scoreboard::tag_to_json(&p.content));
            }
        }
    }
    lines
}

fn guest_perf(game: &mut Game<'_>, conn: u32, command: &str) -> (bool, Vec<Text>) {
    game.run_guest_command_told(crate::game::lan_actions::GuestCommand {
        conn,
        command: command.into(),
        permission: 4,
        integrated: false,
        quiet: false,
    })
    .expect("the guest is connected")
}

/// A guest's typed `/perf start` records that guest (from `lan_acting`,
/// since a guest turn's source is player-shaped), so the tick-end
/// finish — told outside any turn — reaches the guest's connection.
#[test]
#[ignore = "daily"]
fn a_guests_tick_end_lines_arrive_on_their_connection() {
    let mut resources = None;
    let (mut game, rx) = dedicated_server_with_guest(&mut resources);
    let (ok, lines) = guest_perf(&mut game, 2, "perf start");
    assert!(ok, "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.translation_key() == Some("commands.perf.started"))
    );
    guest_chats(&rx);
    game.tick_command_extras();
    let (ok, _) = guest_perf(&mut game, 2, "perf stop");
    assert!(ok);
    game.tick_command_extras();
    let chats = guest_chats(&rx);
    assert!(
        chats.iter().any(|l| l["translate"] == "commands.perf.stopped"),
        "{chats:?}"
    );
    let saved = chats
        .iter()
        .find(|l| l["translate"] == "commands.perf.reportSaved")
        .unwrap_or_else(|| panic!("the guest hears the report line: {chats:?}"));
    let name = saved["with"][0]["text"].as_str().expect("the report name");
    std::fs::remove_file(profiling_dir().join(name)).ok();
}

/// Guest A typing `/execute as <guest B> run perf start` forks B's
/// source without entering B's turn (`lan_acting` stays A): the
/// recording must keep the forked Guest(B) source, so its tick-end
/// lines reach B's connection, not A's.
#[test]
#[ignore = "daily"]
fn an_execute_as_guests_tick_end_lines_arrive_on_the_forked_guest() {
    let mut resources = None;
    let (mut game, mut receivers) =
        dedicated_server_with_guests(&mut resources, &[(2, "PerfGuestA"), (7, "PerfGuestB")]);
    let rx_b = receivers.pop().unwrap();
    let rx_a = receivers.pop().unwrap();
    let (ok, _) = guest_perf(&mut game, 2, "execute as PerfGuestB run perf start");
    assert!(ok);
    guest_chats(&rx_a);
    guest_chats(&rx_b);
    game.tick_command_extras();
    // The stop's source does not matter; the start's does.
    let (ok, _) = guest_perf(&mut game, 2, "perf stop");
    assert!(ok);
    game.tick_command_extras();
    let chats_b = guest_chats(&rx_b);
    assert!(
        chats_b
            .iter()
            .any(|l| l["translate"] == "commands.perf.stopped"),
        "B hears the stopped line: {chats_b:?}"
    );
    let saved = chats_b
        .iter()
        .find(|l| l["translate"] == "commands.perf.reportSaved")
        .unwrap_or_else(|| panic!("B hears the report line: {chats_b:?}"));
    let name = saved["with"][0]["text"].as_str().expect("the report name");
    std::fs::remove_file(profiling_dir().join(name)).ok();
    let chats_a = guest_chats(&rx_a);
    assert!(
        !chats_a
            .iter()
            .any(|l| l["translate"] == "commands.perf.stopped"
                || l["translate"] == "commands.perf.reportSaved"),
        "A hears neither tick-end line: {chats_a:?}"
    );
}

/// An RCON-started recording finishes and saves its report silently:
/// `RconConsoleSource` clears its buffer per command, so the tick-end
/// lines are lost for it where the console's are logged.
#[test]
#[ignore = "daily"]
fn an_rcon_starts_tick_end_lines_are_lost_as_vanillas_are() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    game.level.name = "RconPerfRound2".into();
    game.rcon_source = true;
    let inform = game.console_broadcast.replace(true);
    let started = run_dedicated(&mut game, "perf start", 4);
    game.console_broadcast = inform;
    game.rcon_source = false;
    assert_eq!(started.unwrap(), 0);
    game.tick_command_extras();
    assert!(game.cmds.perf.is_some());
    assert_eq!(run_dedicated(&mut game, "perf stop", 4).unwrap(), 0);
    let lines = crate::game::dedicated::capture_log(|| game.tick_command_extras());
    assert!(game.cmds.perf.is_none(), "the tick end finished it");
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("Stopped performance profiling")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("Created debug report")),
        "{lines:?}"
    );
    // Silently, but saved: take the report by its level name.
    let mut found = 0;
    for entry in std::fs::read_dir(profiling_dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if name.contains("RconPerfRound2") && name.ends_with(".zip") {
            found += 1;
            std::fs::remove_file(&path).ok();
        }
    }
    assert_eq!(found, 1, "the finish saved its report");
}

#[test]
#[ignore = "daily"]
fn below_owners_perf_is_not_there() {
    let mut resources = None;
    let mut game = dedicated_game(&mut resources);
    let dispatcher = horizon_client::command::vanilla::build_for(false, true);
    game.ui.registries.permission = 3;
    for line in ["perf start", "perf stop"] {
        let parsed = dispatcher.parse(line, &game.ui.registries);
        assert!(parsed.executable().is_err(), "{line}");
    }
    assert!(game.cmds.perf.is_none() && game.cmds.perf_delay.is_none());
}
