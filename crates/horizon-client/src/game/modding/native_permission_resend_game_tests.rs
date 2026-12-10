//! Permission answers that act on the server (horizon-rust/horizon#17822): a handler that reloads
//! from inside its answer.

use super::Game;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

fn jail() -> mod_api::PermissionNode {
    mod_api::PermissionNode::new("staff.jail", mod_api::PermissionValueType::Boolean)
}

/// A staff mod with its own handler, `staff.policy`, which grants `staff.jail` to everyone. While
/// answering, it reloads the server once (`reload`).
struct Policy {
    runs: Arc<Mutex<Vec<String>>>,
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
        _: &mut mod_api::PermissionHandlerQueryEvent<'_>,
    ) -> Option<Result<mod_api::PermissionValue, mod_api::PermissionError>> {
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
fn with_policy(reload: bool, test: impl FnOnce(&mut Game<'_>, &Mutex<Vec<String>>)) {
    let runs = Arc::new(Mutex::new(Vec::new()));
    let policy = Policy {
        runs: runs.clone(),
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

/// A reload a handler starts from inside its answer does not rebuild the mods' commands then (the
/// handler's service is out of the game, so the rebuild would open the gated usages): it is left
/// for the next tick, and the gated usage stays gated.
#[test]
#[ignore = "daily"]
fn a_rebuild_asked_inside_a_permission_answer_waits() {
    with_policy(true, |game, _| {
        assert!(game.defers_command_tree());
        let _ = game.permission_query_bool(&jail(), 12);
        assert!(game.defers_command_tree(), "the gated usage stays gated");
        assert!(
            game.fns.reload_deferred,
            "the reload is asked again for the next tick"
        );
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
            levels: game.level_shapes,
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
