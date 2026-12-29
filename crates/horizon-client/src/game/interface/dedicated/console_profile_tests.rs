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
        virtual_operator: Default::default(),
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

#[test]
#[ignore = "daily"]
fn failed_whitelist_reload_warns_the_console_and_still_reports_success() {
    let dir = crate::game::commands::world("whitelist-reload");
    let mut resources = None;
    let (mut game, _alice, _bob) =
        crate::game::commands::server_with_two_operators(&dir, &mut resources);
    let lists = game.server_lists.clone().unwrap();
    let mut state = state(lists.clone());
    let listed = || {
        let lists = lists.lock().unwrap();
        names(lists.white.entries().iter().map(|e| e.user.clone()))
    };
    game.console_line(&mut state, "whitelist add @a[name=Alice]");
    let file = dir.join("whitelist.json");
    std::fs::write(&file, r#"[] {"name":"PrivateEntry"}"#).unwrap();

    let warned = |line: &String| line.starts_with("Failed to load white-list");
    let reloaded = |line: &String| {
        line.contains("commands.whitelist.reloaded") || line.contains("Reloaded the whitelist")
    };
    let console = capture_log(|| game.console_line(&mut state, "whitelist reload"));
    assert_eq!(listed(), ["Alice"]);
    assert!(console.iter().any(warned), "{console:?}");
    assert!(
        console
            .iter()
            .any(|line| line.contains("Keeping the previous white-list")),
        "{console:?}"
    );
    assert!(console.iter().any(reloaded), "{console:?}");
    assert!(!console.iter().any(|line| line.contains("PrivateEntry")));

    // A valid first entry followed by a bad one must not replace the live list either.
    std::fs::write(
        &file,
        r#"[{"uuid":"00000000-0000-0000-0000-000000000007","name":"Bob"},1]"#,
    )
    .unwrap();
    let reply = capture_log(|| game.rcon_line(&mut state, "whitelist reload"));
    assert_eq!(listed(), ["Alice"]);
    assert!(reply.iter().any(reloaded), "{reply:?}");
    assert!(!reply.iter().any(warned), "{reply:?}");

    game.console_line(&mut state, "whitelist add @a[name=Bob]");
    let mut saved = horizon_client::server::user_lists::WhiteList::new(&file);
    saved.load().unwrap();
    assert_eq!(
        names(saved.entries().iter().map(|e| e.user.clone())),
        ["Alice", "Bob"]
    );

    std::fs::write(&file, "[]").unwrap();
    game.console_line(&mut state, "whitelist reload");
    assert!(listed().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// `KickCommand` at the console and RCON: the command takes the players its
/// selector finds (`EntityArgument.players`), not one player named by the
/// first word, the reason is the `MessageArgument` it was given, an empty
/// selector is `argument.entity.notfound.player`, and the server's kick
/// event is recorded.
#[test]
#[ignore = "daily"]
fn console_and_rcon_kick_take_the_selector() {
    use horizon_client::lan::Out;
    use horizon_core::nbt::Tag;
    use std::sync::mpsc;

    fn disconnects(rx: &mpsc::Receiver<Out>) -> Vec<Tag> {
        rx.try_iter()
            .filter_map(|out| match out {
                Out::Disconnect(reason) => Some(reason),
                _ => None,
            })
            .collect()
    }
    fn kicked() -> Tag {
        Tag::compound([(
            "translate",
            Tag::String("multiplayer.disconnect.kicked".into()),
        )])
    }

    let dir = crate::game::commands::world("console-kick");
    let mut resources = None;
    let (mut game, alice, bob) =
        crate::game::commands::server_with_two_operators(&dir, &mut resources);
    // Alice beside the world spawn, Bob a hundred blocks away.
    for (conn, position) in [(1, [2.5, 64.0, 2.5]), (7, [102.5, 64.0, 2.5])] {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(conn, |g| g.position = position);
    }
    let lists = game.server_lists.clone().unwrap();
    let mut state = state(lists);
    // Every case starts with nobody kicked: a guest already on its way out
    // keeps its first reason (`Guest::begin_disconnect`).
    let reset = |game: &mut crate::game::Game<'_>| {
        for conn in [1, 7] {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| g.disconnect_pending = false);
        }
        let _ = (disconnects(&alice), disconnects(&bob));
    };

    // A predicate decides: only Alice, beside the spawn, is kicked, and the
    // dedicated server's event stream hears of it.
    reset(&mut game);
    let before = super::events::since(u64::MAX)["next"].as_u64().unwrap();
    let said = capture_log(|| game.console_line(&mut state, "kick @a[distance=..5]"));
    assert_eq!(disconnects(&alice), [kicked()], "{said:?}");
    assert!(disconnects(&bob).is_empty(), "{said:?}");
    assert!(
        said.iter().any(|l| {
            l.contains("Alice") && (l.contains("Kicked") || l.contains("commands.kick.success"))
        }),
        "{said:?}"
    );
    // The reason as the hub's log language gives it: the translation itself
    // on a server with players' language loaded, its key in this fixture,
    // whose hub has no log language.
    let read = super::events::since(before);
    assert!(
        read["events"].as_array().unwrap().iter().any(|e| {
            e["type"] == "kick"
                && e["name"] == "Alice"
                && ["Kicked from the server", "multiplayer.disconnect.kicked"]
                    .contains(&e["reason"].as_str().unwrap_or_default())
        }),
        "{read}"
    );

    // RCON runs the same console: `@p` is the nearest player to the source.
    reset(&mut game);
    let said = capture_log(|| game.rcon_line(&mut state, "kick @p"));
    assert_eq!(disconnects(&alice), [kicked()], "{said:?}");
    assert!(disconnects(&bob).is_empty(), "{said:?}");

    // The limit too.
    reset(&mut game);
    let said = capture_log(|| game.console_line(&mut state, "kick @a[limit=1]"));
    assert_eq!(disconnects(&alice), [kicked()], "{said:?}");
    assert!(disconnects(&bob).is_empty(), "{said:?}");

    // A name is a selector of one, and the reason keeps its spacing.
    reset(&mut game);
    let said = capture_log(|| game.console_line(&mut state, "kick Bob late  again"));
    assert!(disconnects(&alice).is_empty(), "{said:?}");
    assert_eq!(
        disconnects(&bob),
        [Tag::String("late  again".into())],
        "{said:?}"
    );

    // A selector in the reason names the players it finds, as a player's
    // own `/kick` tells them.
    reset(&mut game);
    let said = capture_log(|| game.rcon_line(&mut state, "kick @a[name=Alice] @a[name=Alice]"));
    assert_eq!(
        disconnects(&alice),
        [Tag::String("Alice".into())],
        "{said:?}"
    );
    assert!(disconnects(&bob).is_empty(), "{said:?}");

    // A selector that finds nobody kicks nobody, with vanilla's error.
    reset(&mut game);
    let said = capture_log(|| game.console_line(&mut state, "kick @a[name=Nobody]"));
    assert!(disconnects(&alice).is_empty(), "{said:?}");
    assert!(disconnects(&bob).is_empty(), "{said:?}");
    assert!(
        said.iter().any(|l| {
            l.contains("No player was found") || l.contains("argument.entity.notfound.player")
        }),
        "{said:?}"
    );

    // A connectionless player a mod made is reached by name, as `/kick`
    // reaches one from a player's own command line.
    let level = game.level("minecraft:overworld").unwrap();
    game.fake_player(level, 100, "robot")
        .expect("a fake player for the kick");
    let said = capture_log(|| game.console_line(&mut state, "kick robot"));
    let robot = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .iter()
        .find(|g| g.name == "robot")
        .expect("the fake player");
    assert!(robot.disconnect_pending, "{said:?}");

    // A fake sharing a real player's name is a different identity: kicking
    // that name kicks the real player only, not the fake namesake.
    game.fake_player(level, 101, "Alice")
        .expect("a fake player sharing Alice's name");
    reset(&mut game);
    let said = capture_log(|| game.console_line(&mut state, "kick Alice"));
    assert_eq!(disconnects(&alice), [kicked()], "{said:?}");
    assert!(disconnects(&bob).is_empty(), "{said:?}");
    let fake_alice = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .iter()
        .find(|g| g.name == "Alice" && g.is_fake())
        .expect("the fake namesake");
    assert!(!fake_alice.disconnect_pending, "{said:?}");
    std::fs::remove_dir_all(&dir).ok();
}
