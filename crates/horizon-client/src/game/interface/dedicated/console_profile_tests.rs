//! `DedicatedServer.handleConsoleInputs` and `DedicatedServer.runCommand`: a console or RCON line runs
//! through `Commands.performPrefixedCommand`, so `op`, `deop`, `ban`, `pardon` and `whitelist` take a
//! `GameProfileArgument` (a selector's players, not a player named `@a`), and Brigadier refuses a line
//! with input left over (`command.unknown.argument`) instead of running its first words.
use super::{Lists, SLOW_TICK_MS, ServerState, capture_log};
use horizon_client::server::user_lists::NameAndId;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

/// The loop's state around `lists`, as `run_dedicated_inner` builds it.
fn state(lists: Arc<Mutex<Lists>>) -> ServerState {
    let (_tx, console) = mpsc::channel();
    ServerState {
        lists,
        console,
        empty_ticks: 0,
        empty_since: None,
        given_back: 0,
        released_at: Instant::now(),
        pause_when_empty_seconds: 0,
        ticks: Default::default(),
        paused: false,
        broadcast_console: true,
        broadcast_rcon: true,
        op_level: 4,
        report: None,
        memory_due: None,
        perf: horizon_client::server_perf::ServerPerf::new(0.0, SLOW_TICK_MS),
        perf_epoch: Instant::now(),
        horizon: horizon_client::server_perf::horizon_options(
            0,
            horizon_client::lod_net::distance_property(None),
            false,
        ),
        view: (2, 2),
        max_players: 4,
        compression: 256,
        game_mode: 0,
        force_game_mode: false,
    }
}

fn names(users: impl IntoIterator<Item = NameAndId>) -> Vec<String> {
    let mut names: Vec<String> = users.into_iter().map(|u| u.name).collect();
    names.sort();
    names
}

#[test]
#[ignore = "daily"]
fn console_profile_commands_take_selectors_and_refuse_extra_arguments() {
    let dir = crate::game::commands::world("console-profiles");
    let mut resources = None;
    let (mut game, _alice, _bob) =
        crate::game::commands::server_with_two_operators(&dir, &mut resources);
    let lists = game.server_lists.clone().unwrap();
    let mut state = state(lists.clone());
    let white = |l: &Lists| names(l.white.entries().iter().map(|e| e.user.clone()));
    let ops = |l: &Lists| names(l.ops.entries().iter().map(|e| e.user.clone()));

    // WhitelistCommand: `@a` is every online player, each added.
    let said = capture_log(|| game.console_line(&mut state, "whitelist add @a"));
    assert_eq!(white(&lists.lock().unwrap()), ["Alice", "Bob"], "{said:?}");
    // OpCommand and DeOpCommands: a selector with its filter; `deop @a` deops whoever is an operator.
    let said = capture_log(|| game.console_line(&mut state, "op @a[name=Bob]"));
    assert_eq!(ops(&lists.lock().unwrap()), ["Bob"], "{said:?}");
    let said = capture_log(|| game.console_line(&mut state, "deop @a"));
    assert!(ops(&lists.lock().unwrap()).is_empty(), "{said:?}");
    let alice = NameAndId {
        id: 1,
        name: "Alice".into(),
    };
    let bob = NameAndId {
        id: 7,
        name: "Bob".into(),
    };
    // PardonCommand: a selector's players are pardoned.
    assert!(lists.lock().unwrap().ban(&bob, "Server", None));
    let said = capture_log(|| game.console_line(&mut state, "pardon @a[name=Bob]"));
    assert!(lists.lock().unwrap().bans.get(&bob).is_none(), "{said:?}");
    // BanPlayerCommands: the reason is a greedy `MessageArgument`, its spacing kept; the source is the
    // console's text name, and an RCON client's is "Rcon".
    let said = capture_log(|| game.console_line(&mut state, "ban @a[name=Alice] two  spaces"));
    let ban = lists.lock().unwrap().bans.get(&alice).cloned();
    let ban = ban.unwrap_or_else(|| panic!("Alice is not banned: {said:?}"));
    assert_eq!(ban.reason.as_deref(), Some("two  spaces"));
    assert_eq!(ban.source, "Server");
    let said = capture_log(|| game.rcon_line(&mut state, "ban @a[name=Bob]"));
    let ban = lists.lock().unwrap().bans.get(&bob).cloned();
    assert_eq!(ban.map(|b| b.source), Some("Rcon".to_owned()), "{said:?}");

    // Input left over is refused, and the command does nothing: the error's context line quotes it.
    for line in [
        "stop now",
        "save-all now",
        "banlist foo",
        "list foo",
        "op Alice Bob",
    ] {
        let said = capture_log(|| game.console_line(&mut state, line));
        let refused = line.rsplit(' ').next().unwrap();
        assert!(
            said.iter()
                .any(|l| l.contains(refused) && l.contains(&line[..2])),
            "{line}: {said:?}"
        );
    }
    let l = lists.lock().unwrap();
    assert!(!l.stop, "`stop now` does not stop the server");
    assert!(ops(&l).is_empty(), "`op Alice Bob` ops nobody");
    drop(l);
    std::fs::remove_dir_all(&dir).ok();
}
