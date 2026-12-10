//! The permission-node gate on mod command paths, played through the game (horizon-rust/horizon#17822,
//! layer 3): who runs a gated path, what a player's tree and completions leave out, what the raw
//! command listeners are offered, and where the command tree is sent when nothing is gated.

use super::Game;
use horizon_client::lan::{Out, PlayerSender};
use horizon_protocol::{
    buf::{Reader, Writer},
    ids::play::clientbound,
};
use std::sync::{Arc, Mutex, mpsc};

fn jail() -> mod_api::PermissionNode {
    mod_api::PermissionNode::new("staff.jail", mod_api::PermissionValueType::Boolean)
}

fn secret() -> mod_api::PermissionNode {
    mod_api::PermissionNode::new("staff.secret", mod_api::PermissionValueType::Boolean)
}

/// What the staff mod heard: each run's literals, and each line its raw listener was offered.
#[derive(Default)]
struct Heard {
    runs: Vec<String>,
    raw: Vec<String>,
    /// Each run's source kind (`function`, `player`, ...), in order.
    origins: Vec<&'static str>,
}

/// A staff mod. `jail <who:word>` asks `staff.jail` (granted from admins) and has no usage level;
/// `secret` asks `staff.secret` (granted to no one) at usage level 2; `kit` is a plain command and
/// `kit give <who:word>` asks `staff.secret`. With `consume_raw` its raw listener takes every line
/// it is offered.
struct Staff {
    heard: Arc<Mutex<Heard>>,
    consume_raw: bool,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Staff {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        event
            .nodes
            .add(
                jail(),
                mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
            )
            .unwrap();
        event
            .nodes
            .add(secret(), mod_api::NodeDefault::Nobody)
            .unwrap();
    }

    fn register_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        event.commands.push(mod_api::Command::new("kit"));
    }

    fn register_node_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::new("jail <who:word>").with_node(&jail()));
        event
            .commands
            .push(mod_api::Command::op("secret", 2).with_node(&secret()));
        event
            .commands
            .push(mod_api::Command::new("kit give <who:word>").with_node(&secret()));
    }

    fn registered_player_command(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisteredPlayerCommandEvent<'_>,
    ) -> mod_api::Flow {
        self.heard.lock().unwrap().raw.push(event.raw.to_owned());
        if self.consume_raw {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }

    fn run_mod_command(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.heard.lock().unwrap();
        heard.runs.push(event.command.literals.join(" "));
        heard.origins.push(match event.source {
            mod_api::CommandSource::Function { .. } => "function",
            mod_api::CommandSource::Player { .. } => "player",
            mod_api::CommandSource::Console { .. } => "console",
            mod_api::CommandSource::CommandBlock { .. } => "command block",
            _ => "other",
        });
        mod_api::Flow::Cancel
    }
}

/// A permission handler, `staff.policy`, that allows every node (`Policy(true)`) or answers each
/// with an error (`Policy(false)`).
struct Policy(bool);

#[mod_api::__subscriptions]
impl mod_api::Hooks for Policy {
    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("staff.policy".to_owned());
    }

    fn permission_handler_query(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        Some(match self.0 {
            true => Ok(mod_api::PermissionValue::Boolean(true)),
            false => Err(mod_api::PermissionError::HandlerFailed),
        })
    }
}

/// A permission handler, `staff.flaky`, that allows every node except for its first answer after
/// it is armed, which is an error.
struct Flaky(Arc<std::sync::atomic::AtomicBool>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for Flaky {
    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("staff.flaky".to_owned());
    }

    fn permission_handler_query(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        Some(
            match self.0.swap(false, std::sync::atomic::Ordering::SeqCst) {
                true => Err(mod_api::PermissionError::HandlerFailed),
                false => Ok(mod_api::PermissionValue::Boolean(true)),
            },
        )
    }
}

/// Two roots whose paths share a prefix: `warn` is a plain command, and both it and `note` have
/// `give <who:word>`, which asks `staff.secret`, and `take <who:word>`, which asks `staff.jail`.
/// `tpx <pos:block_pos>`, whose position is three words, asks `staff.secret`.
struct Shared;

#[mod_api::__subscriptions]
impl mod_api::Hooks for Shared {
    fn register_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        event.commands.push(mod_api::Command::new("warn"));
    }

    fn register_node_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        for root in ["warn", "note"] {
            event.commands.push(
                mod_api::Command::new(&format!("{root} give <who:word>")).with_node(&secret()),
            );
            event
                .commands
                .push(mod_api::Command::new(&format!("{root} take <who:word>")).with_node(&jail()));
        }
        let tpx = mod_api::Command::new("tpx <pos:block_pos>");
        event.commands.push(tpx.with_node(&secret()));
    }
}

/// `pick <name:word>` is a plain command, and its sibling `pick <z:integer>`, whose whole number
/// is a word too, asks `staff.secret`.
struct Pick;

#[mod_api::__subscriptions]
impl mod_api::Hooks for Pick {
    fn register_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::new("pick <name:word>"));
    }

    fn register_node_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::new("pick <z:integer>").with_node(&secret()));
    }
}

/// The staff mod (its raw listener taking every line with `consume_raw`) and `more` mods on a
/// hosted world with guests 12 and 13, the permission handler `handler` selected ("" for the
/// built-in one) and the mods' commands registered.
fn with_staff(
    consume_raw: bool,
    more: Vec<mod_api::ModEntry>,
    handler: &str,
    test: impl FnOnce(&mut Game<'_>, &Mutex<Heard>),
) {
    let heard = Arc::new(Mutex::new(Heard::default()));
    let mut mods = vec![mod_api::ModEntry::new(
        "staff",
        Box::new(Staff {
            heard: heard.clone(),
            consume_raw,
        }),
    )];
    mods.extend(more);
    mod_platform::testing::with_mods(mods.into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes(handler);
            game.register_native_commands();
            test(game, &heard);
        })
    });
}

/// Sets guest `conn`'s operator level.
fn set_level(game: &mut Game<'_>, conn: u32, level: u8) {
    let host = game.lan.as_mut().unwrap();
    let i = host.hub.guests.iter().position(|g| g.conn == conn).unwrap();
    host.hub.guests.update(i, |g| g.permission = level);
}

/// Guest `conn` types `line` at its operator level, as the chat path runs a mod's command.
fn player_runs(game: &mut Game<'_>, conn: u32, line: &str) {
    let level = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .permission;
    game.as_guest(conn, |game| game.perform_native_command(conn, level, line))
        .unwrap();
}

/// Takes the runs and raw lines heard so far.
fn take(heard: &Mutex<Heard>) -> (Vec<String>, Vec<String>) {
    let mut heard = heard.lock().unwrap();
    (
        std::mem::take(&mut heard.runs),
        std::mem::take(&mut heard.raw),
    )
}

/// The paths guest `conn`'s tree leaves out, asked afresh.
fn hidden(game: &mut Game<'_>, conn: u32) -> Vec<Vec<String>> {
    game.forget_node_answers(None);
    game.native_refresh_node_paths(conn);
    game.lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .hidden_command_paths
        .clone()
}

fn path(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// Gives guest `conn` a new sender and returns what it is sent from now on.
fn listen(game: &mut Game<'_>, conn: u32) -> mpsc::Receiver<Out> {
    let (tx, rx) = mpsc::channel();
    let host = game.lan.as_mut().unwrap();
    let i = host.hub.guests.iter().position(|g| g.conn == conn).unwrap();
    host.hub
        .guests
        .update(i, |g| g.sender = PlayerSender::new(tx, Arc::default()));
    rx
}

/// The bodies of the packets sent so far, in order.
fn bodies(rx: &mpsc::Receiver<Out>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for sent in rx.try_iter() {
        match sent {
            Out::Packet(body) => out.push(body.to_vec()),
            Out::Packets(bodies) => out.extend(bodies.into_iter().map(|body| body.to_vec())),
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        }
    }
    out
}

/// The root names a completion of `typed` offers guest `conn`.
fn completions(game: &mut Game<'_>, conn: u32, typed: &str) -> Vec<String> {
    let rx = listen(game, conn);
    let mut w = Writer::new();
    w.varint(7);
    w.string(typed);
    game.guest_suggestions(conn, &w.data);
    for body in bodies(&rx) {
        let mut r = Reader::new(&body);
        if r.varint().unwrap() != clientbound::COMMAND_SUGGESTIONS {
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
    panic!("no command suggestions packet for `{typed}`");
}

/// With the built-in handler a node usage is decided by its node: `jail` has no usage level, but
/// `staff.jail` is granted from admins, so a level-0 player is refused and does not see it while a
/// level-3 player runs it. A source with no player runs it at its usage level.
#[test]
#[ignore = "daily"]
fn the_built_in_handler_decides_a_node_usage_by_its_node() {
    with_staff(false, Vec::new(), "", |game, heard| {
        set_level(game, 12, 0);
        player_runs(game, 12, "jail steve");
        assert_eq!(take(heard).0, Vec::<String>::new());
        assert!(hidden(game, 12).contains(&path(&["jail", "who"])));

        set_level(game, 12, 3);
        player_runs(game, 12, "jail steve");
        assert_eq!(take(heard).0, ["jail"]);
        assert!(!hidden(game, 12).contains(&path(&["jail", "who"])));

        assert!(game.perform_native_console_command("jail steve"));
        assert_eq!(take(heard).0, ["jail"]);
    });
}

/// A node no one is granted refuses a level-4 player, typed directly and through
/// `execute as @s run`, and the completion of an empty line does not offer it.
#[test]
#[ignore = "daily"]
fn a_refused_node_refuses_an_owner_directly_through_execute_and_in_completions() {
    with_staff(false, Vec::new(), "", |game, heard| {
        set_level(game, 12, 4);
        player_runs(game, 12, "secret");
        game.as_guest(12, |game| {
            let previous = std::mem::replace(&mut game.ui.registries.permission, 4);
            game.run_command("execute as @s run secret");
            game.ui.registries.permission = previous;
        })
        .unwrap();
        assert_eq!(take(heard).0, Vec::<String>::new());
        hidden(game, 12);
        let offered = completions(game, 12, "");
        assert!(!offered.iter().any(|name| name == "secret"), "{offered:?}");
        assert!(offered.iter().any(|name| name == "kit"), "{offered:?}");
    });
}

/// A function or a command block has no player behind it: it runs `secret` at the usage's level
/// (2), with the built-in handler and with a handler whose every answer is an error. The function
/// goes through the function runner at its function level, and the mod hears a function origin.
#[test]
#[ignore = "daily"]
fn a_source_with_no_player_runs_a_gated_path_at_its_usage_level() {
    for handler in ["", "staff.policy"] {
        let policy = vec![mod_api::ModEntry::new("policy", Box::new(Policy(false)))];
        with_staff(false, policy, handler, |game, heard| {
            for (level, ran) in [(1u8, false), (2, true)] {
                for function in [false, true] {
                    if function {
                        let permission = game.fns.permission.replace(level);
                        let source = game.server_source();
                        let _ = game.run_function(&gate_function(&["secret"]), None, source);
                        game.fns.permission = permission;
                    } else {
                        let previous_source =
                            game.command_source
                                .replace(super::commands::execute::Source {
                                    block: Some((0, 64, 0)),
                                    ..game.server_source()
                                });
                        let previous = std::mem::replace(&mut game.ui.registries.permission, level);
                        game.run_command("secret");
                        game.ui.registries.permission = previous;
                        game.command_source = previous_source;
                    }
                    let origins = std::mem::take(&mut heard.lock().unwrap().origins);
                    let runs = take(heard).0;
                    assert_eq!(
                        runs.len(),
                        usize::from(ran),
                        "handler `{handler}`, level {level}, function {function}: {runs:?}"
                    );
                    if ran {
                        let origin = if function {
                            "function"
                        } else {
                            "command block"
                        };
                        assert_eq!(origins, [origin], "handler `{handler}`, level {level}");
                    }
                }
            }
        });
    }
}

/// The function `test:gate` with `lines`.
fn gate_function(lines: &[&str]) -> horizon_client::datapack::Function {
    horizon_client::datapack::Function {
        id: "test:gate".into(),
        lines: lines
            .iter()
            .map(|line| horizon_client::datapack::FunctionLine::Command((*line).into()))
            .collect(),
        parameters: Vec::new(),
    }
}

/// A handler whose answer is an error refuses the player, an owner included.
#[test]
#[ignore = "daily"]
fn a_handler_error_refuses_the_player() {
    let policy = vec![mod_api::ModEntry::new("policy", Box::new(Policy(false)))];
    with_staff(false, policy, "staff.policy", |game, heard| {
        set_level(game, 12, 4);
        player_runs(game, 12, "jail steve");
        assert_eq!(take(heard).0, Vec::<String>::new());
        assert!(hidden(game, 12).contains(&path(&["jail", "who"])));
    });
}

/// A function a player runs (or an advancement reward they earn) asks the player's node, not the
/// function's level: the function level 2 meets `secret`'s usage level, but `staff.secret` is
/// granted to no one. `staff.jail`, which the level-4 player has, lets `jail` run, and the mod
/// hears the function as its origin.
#[test]
#[ignore = "daily"]
fn a_function_a_player_runs_asks_the_players_node() {
    with_staff(false, Vec::new(), "", |game, heard| {
        set_level(game, 12, 4);
        game.as_guest(12, |game| {
            let source = game.player_source();
            let _ = game.run_function(&gate_function(&["secret", "jail steve"]), None, source);
        })
        .unwrap();
        let origins = std::mem::take(&mut heard.lock().unwrap().origins);
        assert_eq!(take(heard).0, ["jail"]);
        assert_eq!(origins, ["function"]);
    });
}

/// The raw listener is not offered a gated path its player is refused, so it cannot run what the
/// node refuses; the plain usage of the same root (`kit`) is still offered to it.
#[test]
#[ignore = "daily"]
fn the_raw_listener_is_not_offered_a_refused_path() {
    with_staff(true, Vec::new(), "", |game, heard| {
        set_level(game, 12, 4);
        player_runs(game, 12, "secret");
        player_runs(game, 12, "kit give steve");
        player_runs(game, 12, "kit");
        assert_eq!(take(heard), (Vec::new(), vec!["kit".to_owned()]));
    });
}

/// Where a node refuses the player a gated path under a line's root, only a line that runs a
/// usage the player may run goes to the raw listener; any other goes to the run, which answers
/// it. `note give` is refused and `note take` allowed: `warn x`, `note x`, the partial `note take`
/// and `note` don't run, so they are withheld, as are a position that runs out partway
/// (`tpx 100 64`) or isn't one (`tpx abc`); the plain `warn` and the allowed `note take bob` run,
/// so they are offered.
#[test]
#[ignore = "daily"]
fn a_partial_line_with_a_refused_candidate_is_not_offered_raw() {
    let more = vec![mod_api::ModEntry::new("shared", Box::new(Shared))];
    with_staff(true, more, "", |game, heard| {
        set_level(game, 12, 4);
        let lines = [
            "warn x",
            "note x",
            "note take",
            "warn",
            "note",
            "note take bob",
        ];
        for line in lines.into_iter().chain(["tpx 100 64", "tpx abc"]) {
            player_runs(game, 12, line);
        }
        assert_eq!(take(heard).1, ["warn", "note take bob"]);
    });
}

/// A player refused nothing under a root keeps the raw route for every line of it, whether it
/// runs or not: with a handler that allows every node, `kit foo` and the partial `kit give` reach
/// the raw listener.
#[test]
#[ignore = "daily"]
fn a_player_refused_nothing_under_a_root_keeps_the_raw_route() {
    let policy = vec![mod_api::ModEntry::new("policy", Box::new(Policy(true)))];
    with_staff(true, policy, "staff.policy", |game, heard| {
        set_level(game, 12, 4);
        for line in ["kit foo", "kit give"] {
            player_runs(game, 12, line);
        }
        let offered = vec!["kit foo".to_owned(), "kit give".to_owned()];
        assert_eq!(take(heard), (Vec::new(), offered));
    });
}

/// A node's first answer decides a line's route: a handler that answers `staff.secret` with an
/// error and then grants it refuses the player, so `kit give steve` never reaches the raw
/// listener in that dispatch.
#[test]
#[ignore = "daily"]
fn a_handler_that_errors_then_grants_keeps_the_line_from_the_raw_listener() {
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flaky = vec![mod_api::ModEntry::new(
        "flaky",
        Box::new(Flaky(armed.clone())),
    )];
    with_staff(true, flaky, "staff.flaky", |game, heard| {
        set_level(game, 12, 4);
        armed.store(true, std::sync::atomic::Ordering::SeqCst);
        player_runs(game, 12, "kit give steve");
        assert!(
            !armed.load(std::sync::atomic::Ordering::SeqCst),
            "the node was asked"
        );
        assert_eq!(take(heard).1, Vec::<String>::new());
    });
}

/// A line under a root where the player is refused `kit give` that doesn't run is withheld,
/// whatever its words: one no usage takes (`kit foo`) and a refused literal in another case
/// (`kit GIVE bob`, `kit Give bob`, `kit GIVE 5`). `KIT give 5` is no mod's root as typed, so it
/// never reaches the mods' route at all.
#[test]
#[ignore = "daily"]
fn a_refused_literal_in_another_case_is_not_offered_raw() {
    with_staff(true, Vec::new(), "", |game, heard| {
        set_level(game, 12, 4);
        for line in [
            "kit GIVE bob",
            "kit Give bob",
            "kit GIVE 5",
            "kit foo",
            "KIT give 5",
        ] {
            player_runs(game, 12, line);
        }
        assert_eq!(take(heard), (Vec::new(), Vec::new()));
    });
}

/// A line that runs a usage the player may run keeps the raw route, even where a refused sibling
/// could take its words: `pick 5` runs the plain `pick <name:word>`, which wins the parse, and
/// `pick abc` runs it too. A line that runs nothing (`pick 5 confirm`) is withheld.
#[test]
#[ignore = "daily"]
fn a_line_that_runs_an_allowed_usage_keeps_the_raw_route() {
    let more = vec![mod_api::ModEntry::new("pick", Box::new(Pick))];
    with_staff(true, more, "", |game, heard| {
        set_level(game, 12, 4);
        for line in ["pick 5", "pick 5 confirm", "pick abc"] {
            player_runs(game, 12, line);
        }
        assert_eq!(take(heard).1, ["pick 5", "pick abc"]);
    });
}

/// A held arrival whose first tree waited for its nodes gets it when it is confirmed, even when
/// the last gated path went away while it was held: nothing else sends a tree to a player not
/// yet placed.
#[test]
#[ignore = "daily"]
fn a_held_arrival_gets_its_first_tree_after_the_last_gate_goes() {
    with_staff(false, Vec::new(), "", |game, _| {
        assert!(game.defers_command_tree());
        let host = game.lan.as_mut().unwrap();
        let i = host.hub.guests.iter().position(|g| g.conn == 12).unwrap();
        host.hub.guests.update(i, |g| {
            g.placed = false;
            g.held = true;
        });
        // The placement left the tree out, as the tree was deferred.
        game.send_or_hold_initial_tree(12, true);
        game.permission_service = crate::game::permission_service::PermissionService::failed();
        game.native_commands.refresh = true;
        game.register_native_commands();
        assert!(!game.defers_command_tree(), "no gate is left");
        let rx = listen(game, 12);
        game.send_held_initial_tree(12);
        assert!(
            first(&bodies(&rx), clientbound::COMMANDS).is_some(),
            "the held arrival is sent its first tree"
        );
    });
}

/// A player who leaves takes their kept node answers with them.
#[test]
#[ignore = "daily"]
fn a_leaving_player_drops_their_kept_node_answers() {
    with_staff(false, Vec::new(), "", |game, _| {
        game.kept_node_answer(&jail(), 12);
        assert!(game.node_answers.get(12, "staff.jail").is_some());
        let host = game.lan.as_mut().unwrap();
        let i = host.hub.guests.iter().position(|g| g.conn == 12).unwrap();
        let guest = host.hub.guests.remove(i);
        game.native_guest_left(&guest);
        assert_eq!(game.node_answers.get(12, "staff.jail"), None);
    });
}

/// The index of the first packet in `bodies` with packet id `id`.
fn first(bodies: &[Vec<u8>], id: i32) -> Option<usize> {
    bodies
        .iter()
        .position(|body| Reader::new(body).varint().ok() == Some(id))
}

/// The index of the operator-level entity event (24 to 28) in `bodies`.
fn level_event(bodies: &[Vec<u8>]) -> Option<usize> {
    bodies.iter().position(|body| {
        let mut r = Reader::new(body);
        r.varint().ok() == Some(clientbound::ENTITY_EVENT)
            && body.last().is_some_and(|event| (24..=28).contains(event))
    })
}

/// With no permission node, a respawn sends the command tree where vanilla does: right after the
/// operator-level entity event.
#[test]
#[ignore = "daily"]
fn with_no_node_a_respawn_sends_the_tree_right_after_the_level_event() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("");
            game.register_native_commands();
            set_level(game, 12, 2);
            let rx = listen(game, 12);
            let host = game.lan.as_mut().unwrap();
            let i = host.hub.guests.iter().position(|g| g.conn == 12).unwrap();
            host.hub.guests.update(i, |g| g.dead = true);
            game.guest_respawn(12);
            let sent = bodies(&rx);
            let event = level_event(&sent).expect("the operator-level entity event");
            assert_eq!(
                first(&sent, clientbound::COMMANDS),
                Some(event + 1),
                "the tree follows the level event"
            );
            assert_level_two_tree(&sent[event + 1]);
        });
    });
}

/// With no permission node, a dimension change sends the command tree where vanilla does too:
/// right after the operator-level entity event.
#[test]
#[ignore = "daily"]
fn with_no_node_a_dimension_change_sends_the_tree_right_after_the_level_event() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("");
            game.register_native_commands();
            set_level(game, 12, 2);
            let rx = listen(game, 12);
            game.start_server_trip(12, crate::game::Dim::Nether, None, false);
            let sent = bodies(&rx);
            let event = level_event(&sent).expect("the operator-level entity event");
            assert_eq!(
                first(&sent, clientbound::COMMANDS),
                Some(event + 1),
                "the tree follows the level event"
            );
            assert_level_two_tree(&sent[event + 1]);
        });
    });
}

/// With no permission node, a spectator taken along when the player it watches changes level gets
/// its command tree where vanilla sends it too: right after its operator-level entity event.
#[test]
#[ignore = "daily"]
fn with_no_node_a_spectator_taken_along_gets_the_tree_right_after_the_level_event() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("");
            game.register_native_commands();
            set_level(game, 13, 2);
            let host = game.lan.as_mut().unwrap();
            let watched = host.hub.guest(12).unwrap().entity_id;
            let i = host.hub.guests.iter().position(|g| g.conn == 13).unwrap();
            host.hub
                .guests
                .update(i, |g| g.game_mode = horizon_client::lan::guest::SPECTATOR);
            game.guest_set_camera(i, Some(watched));
            assert!(game.cmds.guest_cameras.contains_key(&13));
            let rx = listen(game, 13);
            game.teleport_spectators(
                watched,
                &super::server_travel::Along {
                    to: crate::game::Dim::Nether,
                    at: Some([0.5, 64.0, 0.5]),
                    rotation: None,
                    portal: None,
                },
            );
            let sent = bodies(&rx);
            let event = level_event(&sent).expect("the spectator's operator-level entity event");
            assert_eq!(
                first(&sent, clientbound::COMMANDS),
                Some(event + 1),
                "the tree follows the level event"
            );
            assert_level_two_tree(&sent[event + 1]);
        });
    });
}

/// `body`, a Commands packet, is the level-2 player's own tree: it has `gamemode`, which a level-0
/// tree leaves out. A node's name is written as its length and its bytes.
fn assert_level_two_tree(body: &[u8]) {
    let written = b"gamemode";
    assert!(
        body.windows(written.len()).any(|w| w == written),
        "a level-2 tree has gamemode"
    );
}
