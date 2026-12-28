//! Permission answers that act on the server (horizon-rust/horizon#17822, layer 4): a handler that
//! resends a tree or reloads from inside its answer, and a node hide that makes trees wait for
//! the player's answers.

use super::Game;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

fn jail() -> mod_api::PermissionNode {
    mod_api::PermissionNode::new("staff.jail", mod_api::PermissionValueType::Boolean)
}

/// A staff mod with its own handler, `staff.policy`, which grants `staff.jail` to everyone. While
/// answering, it resends the asked player's tree (`resend`) or reloads the server once
/// (`reload`).
struct Policy {
    runs: Arc<Mutex<Vec<String>>>,
    resend: bool,
    reload: AtomicBool,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Policy {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        event
            .nodes
            .add(
                jail(),
                mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
            )
            .unwrap();
    }

    fn register_node_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::new("jail <who:word>").with_node(&jail()));
    }

    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("staff.policy".to_owned());
    }

    fn permission_handler_query(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        if self.resend
            && let Some(player) = host.player(event.uuid)
        {
            let _ = host.player_resend_command_tree(player);
        }
        if self.reload.swap(false, Ordering::SeqCst) {
            host.commands().run_command("reload");
        }
        Some(Ok(mod_api::PermissionValue::Boolean(true)))
    }

    fn run_mod_command(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RunModCommandEvent<'_>,
    ) -> mod_api::Flow {
        self.runs
            .lock()
            .unwrap()
            .push(event.command.literals.join(" "));
        mod_api::Flow::Cancel
    }
}

/// The policy mod on a hosted world with guests 12 and 13 at level 0, its handler selected and
/// the commands registered.
fn with_policy(resend: bool, reload: bool, test: impl FnOnce(&mut Game<'_>, &Mutex<Vec<String>>)) {
    let runs = Arc::new(Mutex::new(Vec::new()));
    let policy = Policy {
        runs: runs.clone(),
        resend,
        reload: AtomicBool::new(reload),
    };
    let mods = vec![mod_api::ModEntry::new("policy", Box::new(policy))];
    mod_platform::testing::with_mods(mods.into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("staff.policy");
            game.register_native_commands();
            test(game, &runs);
        })
    });
}

/// A handler that resends the asked player's tree from inside its answer is not refused by its
/// own resend: the run it answers goes ahead, and the answer kept for the player's tree is its
/// grant, not the refusal a query asked inside it would have met.
#[test]
#[ignore = "daily"]
fn a_handler_that_resends_from_its_answer_keeps_its_grant() {
    with_policy(true, false, |game, runs| {
        game.as_guest(12, |game| game.perform_native_command(12, 0, "jail steve"))
            .unwrap();
        assert_eq!(*runs.lock().unwrap(), ["jail"]);
        assert_eq!(game.node_answers.get(12, "staff.jail"), Some(true));
        let hidden = &game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .unwrap()
            .hidden_command_paths;
        assert!(hidden.is_empty(), "{hidden:?}");
    });
}

/// A reload a handler starts from inside its answer does not rebuild the mods' commands then (the
/// handler's service is out of the game, so the rebuild would open the gated usages): it is left
/// for the next tick, and the gated usage stays gated.
#[test]
#[ignore = "daily"]
fn a_rebuild_asked_inside_a_permission_answer_waits() {
    with_policy(false, true, |game, _| {
        assert!(game.defers_command_tree());
        let _ = game.permission_query_bool(&jail(), 12);
        assert!(game.defers_command_tree(), "the gated usage stays gated");
        assert!(
            game.fns.reload_deferred,
            "the reload is asked again for the next tick"
        );
    });
}

/// A player hidden by a node makes trees wait for the player's answers, as a gated path does:
/// the sight of node-hidden players is decided with the tree.
#[test]
#[ignore = "daily"]
fn a_node_hide_defers_the_command_tree() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("");
            game.register_native_commands();
            assert!(!game.defers_command_tree());
            let hidden = game.player(12).unwrap();
            assert!(game.player_hide_node(hidden, Some(&jail())));
            assert!(game.defers_command_tree());
            assert!(game.player_hide_node(hidden, None));
            assert!(!game.defers_command_tree());
        })
    });
}

fn see() -> mod_api::PermissionNode {
    mod_api::PermissionNode::new("staff.see", mod_api::PermissionValueType::Boolean)
}

/// A handler, `staff.flip`, that changes its mind about `staff.jail`: its first answer (once
/// `jail_answers` is 0) grants and asks for the player's tree again; asked again, in that resend,
/// it refuses and hides `target` from whom `staff.see` does not grant. `staff.see` grants everyone.
struct Flipping {
    jail_answers: Arc<AtomicU32>,
    target: Arc<Mutex<Option<u128>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Flipping {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        for node in [jail(), see()] {
            event
                .nodes
                .add(
                    node,
                    mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
                )
                .unwrap();
        }
    }

    fn register_node_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::new("jail <who:word>").with_node(&jail()));
    }

    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("staff.flip".to_owned());
    }

    fn permission_handler_query(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        if event.node.name == see().name {
            return Some(Ok(mod_api::PermissionValue::Boolean(true)));
        }
        if self.jail_answers.fetch_add(1, Ordering::SeqCst) == 0 {
            if let Some(player) = host.player(event.uuid) {
                let _ = host.player_resend_command_tree(player);
            }
            return Some(Ok(mod_api::PermissionValue::Boolean(true)));
        }
        let target = *self.target.lock().unwrap();
        if let Some(player) = target.and_then(|uuid| host.player(uuid)) {
            let _ = player.hide_node(host, Some(&see()));
        }
        Some(Ok(mod_api::PermissionValue::Boolean(false)))
    }
}

/// A changed answer and a sight change a handler makes in one deferred batch both survive: the
/// resend asked inside the first answer runs only once that answer is kept and the tree's paths
/// are stored, so its newer answer is not overwritten by the older one, and the hide it brings
/// stays pending for the next pass instead of being dropped.
#[test]
#[ignore = "daily"]
fn a_changed_answer_and_a_sight_change_in_a_deferred_batch_both_survive() {
    let jail_answers = Arc::new(AtomicU32::new(1));
    let target = Arc::new(Mutex::new(None));
    let flipping = Flipping {
        jail_answers: jail_answers.clone(),
        target: target.clone(),
    };
    let mods = vec![mod_api::ModEntry::new("flip", Box::new(flipping))];
    mod_platform::testing::with_mods(mods.into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("staff.flip");
            game.register_native_commands();
            let hidden = game.player(13).unwrap().uuid();
            *target.lock().unwrap() = Some(hidden);
            jail_answers.store(0, Ordering::SeqCst);
            game.forget_node_answers(None);
            game.native_refresh_node_paths(12);
            assert_eq!(
                game.node_answers.get(12, "staff.jail"),
                Some(false),
                "the resend's newer answer is kept"
            );
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(
                !guest.hidden_command_paths.is_empty(),
                "the tree follows the newer answer"
            );
            // The next pass refreshes the sight the batch's hide asked for.
            game.run_deferred_tree_resends();
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert!(
                guest.tracker.sees_hidden(hidden),
                "the hide made in the batch reaches the sight"
            );
        })
    });
}

/// A mod whose `q2cmd` takes a second word once its handler, asked while `ask` is set, has run
/// `command` from inside its answer.
struct Changing {
    two_words: Arc<AtomicBool>,
    ask: Arc<AtomicBool>,
    command: &'static str,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Changing {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        event
            .nodes
            .add(
                jail(),
                mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
            )
            .unwrap();
    }

    fn register_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        let usage = if self.two_words.load(Ordering::SeqCst) {
            "q2cmd <a:word> <b:word>"
        } else {
            "q2cmd <a:word>"
        };
        event.commands.push(mod_api::Command::new(usage));
    }

    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("q2.policy".to_owned());
    }

    fn permission_handler_query(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        if self.ask.swap(false, Ordering::SeqCst) {
            self.two_words.store(true, Ordering::SeqCst);
            for line in self.command.lines() {
                host.commands().run_command(line);
            }
        }
        Some(Ok(mod_api::PermissionValue::Boolean(true)))
    }
}

/// The `Changing` mod with `command` (one command a line) on a hosted world whose data pack
/// `file/q2` has the function `q2:two`, `q2cmd x y`, which needs `q2cmd`'s second word.
fn with_changing(
    command: &'static str,
    test: impl FnOnce(&mut Game<'_>, &AtomicBool, &AtomicBool),
) {
    let two_words = Arc::new(AtomicBool::new(false));
    let ask = Arc::new(AtomicBool::new(false));
    let changing = Changing {
        two_words: two_words.clone(),
        ask: ask.clone(),
        command,
    };
    let mods = vec![mod_api::ModEntry::new("q2", Box::new(changing))];
    mod_platform::testing::with_mods(mods.into(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            load_hosted_world(game, scratch.path(), &[("q2", "q2cmd x y")]);
            assert!(
                !game.fns.store.functions.contains_key("q2:two"),
                "`q2cmd` takes one word at first"
            );
            game.gather_permission_nodes("q2.policy");
            test(game, &two_words, &ask);
        })
    });
}

/// Loads and hosts a world in `scratch` whose data packs `file/<name>` each have the function
/// `<name>:two` with `body`.
fn load_hosted_world(game: &mut Game<'_>, scratch: &std::path::Path, packs: &[(&str, &str)]) {
    let folder = "reload-inside-an-answer";
    let world = scratch.join(folder);
    for (name, body) in packs {
        let pack = world.join("datapacks").join(name);
        std::fs::create_dir_all(pack.join(format!("data/{name}/function"))).unwrap();
        let f = horizon_core::version::DATA_PACK_FORMAT;
        std::fs::write(
            pack.join("pack.mcmeta"),
            serde_json::json!({"pack":{
                "description":"A function in the new syntax", "pack_format":f.0,
                "min_format":[f.0,f.1], "max_format":[f.0,f.1]
            }})
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            pack.join(format!("data/{name}/function/two.mcfunction")),
            body,
        )
        .unwrap();
    }
    let mut request = crate::game::world_loading::WorldRequest::new(
        folder,
        None,
        Some(3042),
        true,
        None,
        game.level.rule_registry.clone(),
    )
    .unwrap();
    request.save_root = world;
    game.load_world(request).unwrap();
    // Hosted, as a server mod's `run_command` runs nothing without a host.
    game.lan_host(
        super::lan::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        horizon_client::lan::NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..horizon_client::lan::NetConfig::lan(0, String::new(), 2)
        },
        horizon_client::lan::hub::HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: game.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 2,
            integrated: true,
            levels: game.level_shapes.clone(),
            level_seeds: game.levels.runtime.seeds(),
        },
    )
    .unwrap();
}

/// A reload a handler asks for inside its answer is done whole at the next tick: the mods'
/// commands are rebuilt and the functions admitted against them together, not admitted against
/// the old commands now. The mod's `q2cmd` takes a second word from that reload on, and the data
/// pack's function that gives it two is kept.
#[test]
#[ignore = "daily"]
fn a_reload_asked_inside_a_permission_answer_is_done_whole_at_the_next_tick() {
    with_changing("reload", |game, two_words, ask| {
        ask.store(true, Ordering::SeqCst);
        let _ = game.permission_query_bool(&jail(), 12);
        assert!(
            two_words.load(Ordering::SeqCst),
            "the handler asked for the reload"
        );
        // The next tick.
        game.register_native_commands();
        assert!(
            game.fns.store.functions.contains_key("q2:two"),
            "{:?}",
            game.fns.store.errors
        );
    });
}

/// `/datapack enable` asked inside a permission answer is done whole at the next tick, as a
/// reload is: the pack's functions are admitted against the mods' rebuilt commands, not against
/// the old ones now. The pack is off first; the handler turns it on while `q2cmd` gains its
/// second word, and the pack's function that gives it two is kept.
#[test]
#[ignore = "daily"]
fn a_datapack_enable_asked_inside_a_permission_answer_is_done_whole_at_the_next_tick() {
    with_changing(r#"datapack enable "file/q2""#, |game, two_words, ask| {
        assert!(game.run_command(r#"datapack disable "file/q2""#));
        ask.store(true, Ordering::SeqCst);
        let _ = game.permission_query_bool(&jail(), 12);
        assert!(
            two_words.load(Ordering::SeqCst),
            "the handler asked for the change"
        );
        // The next tick.
        game.register_native_commands();
        assert!(
            game.fns.store.functions.contains_key("q2:two"),
            "{:?}",
            game.fns.store.errors
        );
    });
}

/// A `/datapack enable` waiting for the next tick leaves the live selection as it is, so
/// `datapack list` inside the answer still counts the packs without it.
#[test]
#[ignore = "daily"]
fn a_waiting_datapack_enable_is_not_listed_before_it_is_done() {
    let command = concat!(
        "datapack enable \"file/q2\"
",
        "execute store result score #in q run datapack list enabled"
    );
    with_changing(command, |game, _, ask| {
        assert!(game.run_command(r#"datapack disable "file/q2""#));
        assert!(game.run_command("scoreboard objectives add q dummy"));
        let before = "execute store result score #before q run datapack list enabled";
        assert!(game.run_command(before));
        ask.store(true, Ordering::SeqCst);
        let _ = game.permission_query_bool(&jail(), 12);
        assert!(game.run_command("execute if score #in q = #before q"));
    });
}

/// Datapack changes asked inside one answer wait and are done in order at the next tick, each
/// checked against the selection the ones before it make: `enable` then `disable` leaves the pack
/// off, and `disable` then `enable` leaves it on (its function `q2:two` is loaded).
#[test]
#[ignore = "daily"]
fn waiting_datapack_changes_are_done_in_order() {
    let cases = [
        (
            "datapack enable \"file/q2\"
datapack disable \"file/q2\"",
            true,
            false,
        ),
        (
            "datapack disable \"file/q2\"
datapack enable \"file/q2\"",
            false,
            true,
        ),
    ];
    for (command, off_first, on) in cases {
        with_changing(command, |game, _, ask| {
            if off_first {
                assert!(game.run_command(r#"datapack disable "file/q2""#));
            }
            ask.store(true, Ordering::SeqCst);
            let _ = game.permission_query_bool(&jail(), 12);
            // The next tick.
            game.register_native_commands();
            let loaded = game.fns.store.functions.contains_key("q2:two");
            assert_eq!(loaded, on, "{command}");
        });
    }
}

/// A mod with its own handler, `q2.policy`, which grants every node. Asked at step 1, it asks for
/// `first` (one command a line) from inside its answer. At step 2 its `register_commands`, which
/// a pack change runs, asks `staff.jail`; that answer (step 3) asks for `then`. Step 4 is done.
struct Twin {
    step: Arc<std::sync::atomic::AtomicU8>,
    first: &'static str,
    then: &'static str,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Twin {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        event
            .nodes
            .add(
                jail(),
                mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
            )
            .unwrap();
    }

    fn register_commands(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        if self
            .step
            .compare_exchange(2, 3, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let _ = host.permission_query(&jail(), 0xb0b, &[]);
        }
    }

    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("q2.policy".to_owned());
    }

    fn permission_handler_query(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        let lines = match self.step.load(Ordering::SeqCst) {
            1 => self.first,
            3 => self.then,
            _ => "",
        };
        for line in lines.lines() {
            host.commands().run_command(line);
        }
        let _ = self
            .step
            .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
            .or_else(|_| {
                self.step
                    .compare_exchange(3, 4, Ordering::SeqCst, Ordering::SeqCst)
            });
        Some(Ok(mod_api::PermissionValue::Boolean(true)))
    }
}

/// Datapack changes still waiting while an earlier one is done count when a change asked during
/// it is checked. Enables for `file/qa` and `file/qb` wait; enabling `qa` asks the handler, which
/// disables `qb`. That is accepted, since `qb`'s enable is still waiting, and is done at the tick
/// after, so `qb` ends off and `qa` on.
#[test]
#[ignore = "daily"]
fn a_change_asked_while_waiting_changes_are_done_sees_the_ones_not_done_yet() {
    let step = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let twin = Twin {
        step: step.clone(),
        first: "datapack enable \"file/qa\"\ndatapack enable \"file/qb\"",
        then: "datapack disable \"file/qb\"",
    };
    let mods = vec![mod_api::ModEntry::new("q2", Box::new(twin))];
    mod_platform::testing::with_mods(mods.into(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            load_hosted_world(game, scratch.path(), &[("qa", "say a"), ("qb", "say b")]);
            game.gather_permission_nodes("q2.policy");
            for pack in ["file/qa", "file/qb"] {
                assert!(game.run_command(&format!("datapack disable \"{pack}\"")));
            }
            step.store(1, Ordering::SeqCst);
            let _ = game.permission_query_bool(&jail(), 12);
            // The next tick, then the one after.
            game.register_native_commands();
            assert_eq!(
                step.load(Ordering::SeqCst),
                4,
                "asked while `qa` was enabled"
            );
            game.register_native_commands();
            let on = |pack: &str| game.fns.enabled().iter().any(|id| id == pack);
            assert!(on("file/qa"), "{:?}", game.fns.enabled());
            assert!(!on("file/qb"), "{:?}", game.fns.enabled());
        })
    });
}

/// Gives guest `conn` a new sender and returns what it is sent from now on.
fn listen(game: &mut Game<'_>, conn: u32) -> std::sync::mpsc::Receiver<horizon_client::lan::Out> {
    let (tx, rx) = std::sync::mpsc::channel();
    let host = game.lan.as_mut().unwrap();
    let i = host.hub.guests.iter().position(|g| g.conn == conn).unwrap();
    host.hub.guests.update(i, |g| {
        g.sender = horizon_client::lan::PlayerSender::new(tx, Arc::default());
    });
    rx
}

/// The Commands packets sent so far, in order.
fn trees(rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>) -> Vec<Vec<u8>> {
    use horizon_client::lan::Out;
    let mut bodies = Vec::new();
    for sent in rx.try_iter() {
        match sent {
            Out::Packet(body) => bodies.push(body.to_vec()),
            Out::Packets(sent) => bodies.extend(sent.into_iter().map(|body| body.to_vec())),
            Out::Disconnect(_) => panic!("unexpected disconnect"),
        }
    }
    bodies.retain(|body| {
        horizon_protocol::buf::Reader::new(body).varint().ok()
            == Some(horizon_protocol::ids::play::clientbound::COMMANDS)
    });
    bodies
}

/// Whether the Commands packet `body` has the `jail` node (a name is written as its length and
/// its bytes).
fn has_jail(body: &[u8]) -> bool {
    body.windows(5).any(|w| w == b"\x04jail")
}

/// A tree sent with fresh nodes is one publication: a resend the handler asks for while its nodes
/// are asked waits until that tree is sent. The player gets the tree its first answer decided
/// (`jail` granted), then the resend's (`jail` refused), not the resend's twice.
#[test]
#[ignore = "daily"]
fn a_resend_asked_while_a_fresh_tree_is_decided_runs_after_its_send() {
    let jail_answers = Arc::new(AtomicU32::new(1));
    let flipping = Flipping {
        jail_answers: jail_answers.clone(),
        target: Arc::new(Mutex::new(None)),
    };
    let mods = vec![mod_api::ModEntry::new("flip", Box::new(flipping))];
    mod_platform::testing::with_mods(mods.into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("staff.flip");
            game.register_native_commands();
            let rx = listen(game, 12);
            jail_answers.store(0, Ordering::SeqCst);
            game.send_tree_with_fresh_nodes(12);
            let sent = trees(&rx);
            assert!(
                jail_answers.load(Ordering::SeqCst) >= 2,
                "the send's answer and the resend's"
            );
            assert_eq!(sent.len(), 2, "the send's tree, then the resend's");
            assert!(has_jail(&sent[0]), "the send's tree follows its own answer");
            assert!(
                !has_jail(&sent[1]),
                "the resend's tree follows the newer answer"
            );
        })
    });
}

/// A handler, `staff.relay`, that grants `staff.jail`. Its first answer once `start` is set asks
/// for `a`'s tree again; answering for `a` (in that resend) it asks for `b`'s.
struct Relay {
    start: Arc<AtomicBool>,
    players: Arc<Mutex<Option<(u128, u128)>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for Relay {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        event
            .nodes
            .add(
                jail(),
                mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
            )
            .unwrap();
    }

    fn register_node_commands(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
    ) {
        event
            .commands
            .push(mod_api::Command::new("jail <who:word>").with_node(&jail()));
    }

    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("staff.relay".to_owned());
    }

    fn permission_handler_query(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
        if let Some((a, b)) = *self.players.lock().unwrap() {
            let ask = if self.start.swap(false, Ordering::SeqCst) {
                Some(a)
            } else {
                (event.uuid == a).then_some(b)
            };
            if let Some(player) = ask.and_then(|uuid| host.player(uuid)) {
                let _ = host.player_resend_command_tree(player);
            }
        }
        Some(Ok(mod_api::PermissionValue::Boolean(true)))
    }
}

/// A resend asked for another player while a deferred batch is sent is kept for the next pass:
/// `a`'s resend asks for `b`'s tree, and `b` gets a fresh one. Only a repeat for a player the batch
/// served is dropped.
#[test]
#[ignore = "daily"]
fn a_resend_a_batch_asks_for_another_player_is_kept_for_the_next_pass() {
    let start = Arc::new(AtomicBool::new(false));
    let players = Arc::new(Mutex::new(None));
    let relay = Relay {
        start: start.clone(),
        players: players.clone(),
    };
    let mods = vec![mod_api::ModEntry::new("relay", Box::new(relay))];
    mod_platform::testing::with_mods(mods.into(), || {
        super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.gather_permission_nodes("staff.relay");
            game.register_native_commands();
            let a = game.player(12).unwrap().uuid();
            let b = game.player(13).unwrap().uuid();
            *players.lock().unwrap() = Some((a, b));
            let rx = listen(game, 13);
            start.store(true, Ordering::SeqCst);
            // The first answer asks for `a`'s tree; `a`'s resend, sent once the query ends, asks
            // for `b`'s; the pass after it sends `b`'s.
            let _ = game.permission_query_bool(&jail(), a);
            game.run_deferred_tree_resends();
            game.run_deferred_tree_resends();
            assert!(!trees(&rx).is_empty(), "`b` is sent a fresh tree");
        })
    });
}
