#[test]
fn native_usages_parse_with_their_permissions_in_the_server_dispatcher() {
    let (tree, _, problems) = tree(&[
        mod_api::Command::new("warp [name:word]"),
        mod_api::Command::op("warp set <amount:integer>", 2),
        mod_api::Command::new("toggle <enabled:boolean>"),
    ]);
    assert!(problems.is_empty(), "{problems:?}");
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    let mut registries = horizon_client::command::Registries::default();
    assert!(dispatcher.parse("warp", &registries).executable().is_ok());
    assert!(
        dispatcher
            .parse("warp home", &registries)
            .executable()
            .is_ok()
    );
    assert!(
        dispatcher
            .parse("warp set 7", &registries)
            .executable()
            .is_err()
    );
    registries.permission = 2;
    assert!(
        dispatcher
            .parse("warp set 7", &registries)
            .executable()
            .is_ok()
    );
    assert!(
        dispatcher
            .parse("warp set nope", &registries)
            .executable()
            .is_err()
    );
    assert!(
        dispatcher
            .parse("warp set", &registries)
            .executable()
            .is_err()
    );
    assert!(
        dispatcher
            .parse("toggle true", &registries)
            .executable()
            .is_ok()
    );
    assert!(
        dispatcher
            .parse("toggle maybe", &registries)
            .executable()
            .is_err()
    );
}

/// A usage's alias is registered, parsed, listed and run as a root of its own: the dispatcher
/// takes `t 7`, `command_info` answers `t` as `tool`, and the mod hears the word typed.
#[test]
#[ignore = "daily"]
fn a_registered_alias_is_looked_up_and_runs_the_command() {
    struct Aliased(Arc<Mutex<Vec<(String, i32)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Aliased {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event
                .commands
                .push(mod_api::Command::new("tool <n:integer>").alias("t"));
            // Vanilla's `time` is taken: this alias is left out, the command stays.
            event
                .commands
                .push(mod_api::Command::new("clock").alias("time"));
        }

        fn run_mod_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            let Some(mod_api::CommandArgumentValue::Integer(n)) = event.command.argument("n")
            else {
                return mod_api::Flow::Continue;
            };
            self.0
                .lock()
                .unwrap()
                .push((event.command.literals[0].clone(), *n));
            mod_api::Flow::Cancel
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "aliased",
            Box::new(Aliased(heard.clone())),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                let registered = game.native_commands.registered.as_ref().unwrap();
                assert!(registered.levels.contains_key("tool"));
                assert!(registered.levels.contains_key("t"));
                assert_eq!(
                    registered.aliases,
                    HashMap::from([("t".to_owned(), "tool".to_owned())]),
                    "vanilla's `time` is not an alias of `clock`"
                );
                let dispatcher = &game.ui.dispatcher.0;
                for line in ["tool 7", "t 7"] {
                    assert!(
                        dispatcher
                            .parse(line, &game.ui.registries)
                            .executable()
                            .is_ok(),
                        "{line}"
                    );
                }
                assert!(
                    dispatcher
                        .parse("t nope", &game.ui.registries)
                        .executable()
                        .is_err()
                );
                let info = game.native_command_info("t").unwrap();
                assert_eq!(info.name, "tool");
                assert_eq!(info.aliases, ["t"]);
                assert_eq!(info.usages, ["tool <n:integer>"]);
                assert!(game.native_command_names().contains(&"t".to_owned()));
                assert!(game.perform_native_console_command("t 7"));
                assert!(game.perform_native_console_command("tool 8"));
            });
        },
    );
    assert_eq!(
        *heard.lock().unwrap(),
        [("t".to_owned(), 7), ("tool".to_owned(), 8)]
    );
}

#[test]
#[ignore = "daily"]
fn command_refresh_rebuilds_the_typed_dispatcher_only_on_request() {
    use std::sync::atomic::AtomicUsize;
    struct ChangingCommands {
        changed: Arc<AtomicBool>,
        registrations: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ChangingCommands {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            self.registrations.fetch_add(1, Ordering::Relaxed);
            event.commands.push(mod_api::Command::new(
                if self.changed.load(Ordering::Relaxed) {
                    "after <n:integer>"
                } else {
                    "before"
                },
            ));
        }
        fn player_commands_sent(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::PlayerCommandsSentEvent<'_>,
        ) {
            event.names.retain(|name| name != "before");
        }
    }
    let changed = Arc::new(AtomicBool::new(false));
    let registrations = Arc::new(AtomicUsize::new(0));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "refresh",
            Box::new(ChangingCommands {
                changed: changed.clone(),
                registrations: registrations.clone(),
            }),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                assert_eq!(registrations.load(Ordering::Relaxed), 1);
                changed.store(true, Ordering::Relaxed);
                game.register_native_commands();
                assert_eq!(registrations.load(Ordering::Relaxed), 1);
                let registered = game.native_commands.registered.as_ref().unwrap();
                assert!(registered.levels.contains_key("before"));
                mod_api::Commands::refresh_commands(game);
                mod_api::Commands::refresh_commands(game);
                assert_eq!(
                    registrations.load(Ordering::Relaxed),
                    1,
                    "requests are deferred"
                );
                game.register_native_commands();
                assert!(!game.native_commands.refresh);
                assert_eq!(
                    registrations.load(Ordering::Relaxed),
                    2,
                    "requests coalesce"
                );
                let commands = game.native_commands.registered.as_ref().unwrap();
                assert!(!commands.levels.contains_key("before"));
                assert!(commands.levels.contains_key("after"));
                let dispatcher = &game.ui.dispatcher.0;
                assert!(
                    dispatcher
                        .parse("after 7", &game.ui.registries)
                        .executable()
                        .is_ok()
                );
                assert!(
                    dispatcher
                        .parse("after nope", &game.ui.registries)
                        .executable()
                        .is_err()
                );
                assert!(
                    dispatcher
                        .parse("before", &game.ui.registries)
                        .executable()
                        .is_err()
                );
                game.register_native_commands();
                assert_eq!(registrations.load(Ordering::Relaxed), 2);
                mod_api::Commands::refresh_commands(game);
                game.register_native_commands();
                assert_eq!(registrations.load(Ordering::Relaxed), 3);
                assert!(game.native_commands.level("after").is_some());
                changed.store(false, Ordering::Relaxed);
                game.reload_datapacks(false, &game.level.enabled_features.clone())
                    .unwrap();
                let (sent, received) = std::sync::mpsc::channel();
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |guest| {
                        guest.sender =
                            horizon_client::lan::PlayerSender::new(sent, Default::default());
                    })
                    .unwrap();
                game.register_native_commands();
                let packet = received
                    .try_iter()
                    .flat_map(|out| match out {
                        horizon_client::lan::Out::Packet(body) => vec![body],
                        horizon_client::lan::Out::Packets(bodies) => bodies,
                        horizon_client::lan::Out::Disconnect(_) => {
                            panic!("reload disconnected guest")
                        }
                    })
                    .find_map(|body| {
                        let mut reader = horizon_protocol::buf::Reader::new(&body);
                        let id = reader.varint().unwrap();
                        match C::decode(id, &body[reader.position()..]).unwrap() {
                            C::Commands(packet) => Some(packet),
                            _ => None,
                        }
                    })
                    .expect("reload must deliver a command tree");
                let names: Vec<_> = packet.nodes[packet.root as usize]
                    .children
                    .iter()
                    .map(|&i| packet.nodes[i as usize].name.as_str())
                    .collect();
                assert!(!names.is_empty());
                assert!(
                    !names.contains(&"before"),
                    "new reload root must be filtered"
                );
                assert!(!names.contains(&"after"), "old root must be retired");
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn direct_player_mod_commands_can_validate_their_own_arguments() {
    #[derive(Default)]
    struct Observations {
        raw: Vec<(u128, String)>,
        cancelled: Vec<String>,
        typed: Vec<i32>,
    }
    struct Commands(Arc<Mutex<Observations>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Commands {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event
                .commands
                .push(mod_api::Command::op("raw <coins:integer>", 3));
        }

        fn registered_player_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisteredPlayerCommandEvent<'_>,
        ) -> mod_api::Flow {
            assert_eq!(event.permission, 3);
            self.0
                .lock()
                .unwrap()
                .raw
                .push((event.player.uuid(), event.raw.to_owned()));
            match event.raw {
                "raw 3" => mod_api::Flow::Continue,
                "raw 2" => {
                    event.cancelled = true;
                    mod_api::Flow::Continue
                }
                _ => mod_api::Flow::Cancel,
            }
        }

        fn run_mod_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            let Some(mod_api::CommandArgumentValue::Integer(coins)) =
                event.command.argument("coins")
            else {
                panic!("expected typed coins");
            };
            self.0.lock().unwrap().typed.push(*coins);
            mod_api::Flow::Cancel
        }
    }

    struct ClearCancellation(Arc<Mutex<Observations>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ClearCancellation {
        #[listener(receive_cancelled)]
        fn registered_player_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisteredPlayerCommandEvent<'_>,
        ) -> mod_api::Flow {
            if event.cancelled {
                self.0.lock().unwrap().cancelled.push(event.raw.to_owned());
                event.cancelled = false;
            }
            mod_api::Flow::Continue
        }
    }

    let heard = Arc::new(Mutex::new(Observations::default()));
    mod_platform::testing::with_mods(
        vec![
            mod_api::ModEntry::new("raw_commands", Box::new(Commands(heard.clone()))),
            mod_api::ModEntry::new("clear_cancel", Box::new(ClearCancellation(heard.clone()))),
        ]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                game.as_guest(12, |game| {
                    let line = "raw 2147483648";
                    assert!(!game.perform_native_command(12, 0, line));
                    assert!(game.perform_native_command(12, 3, line));
                    assert!(game.perform_native_command(12, 3, "raw 1"));
                    assert!(game.perform_native_command(12, 3, "raw 2"));
                    assert!(game.perform_native_command(12, 3, "raw 3"));
                })
                .unwrap();
                assert!(game.perform_native_console_command("raw 4"));
            })
        },
    );
    let heard = heard.lock().unwrap();
    assert_eq!(
        heard.raw,
        [
            (12, "raw 2147483648".into()),
            (12, "raw 1".into()),
            (12, "raw 2".into()),
            (12, "raw 3".into()),
        ]
    );
    assert_eq!(heard.cancelled, ["raw 2147483648", "raw 1", "raw 2"]);
    assert_eq!(
        heard.typed,
        [3, 4],
        "only the unhandled player command and the console command reach typed dispatch"
    );
}

#[test]
#[ignore = "daily"]
fn native_mod_command_raw_is_hidden_from_reentrant_hooks() {
    struct Menus(Arc<AtomicBool>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Menus {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.push(mod_api::Command::new("open_menu"));
        }

        fn run_mod_command(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            let mod_api::CommandSource::Player { player, .. } = event.source else {
                panic!("expected a player command");
            };
            assert_eq!(host.mod_command_raw().as_deref(), Some("open_menu"));
            assert!(
                host.open_menu(
                    player.uuid(),
                    1,
                    mod_api::Text::literal("Test"),
                    Vec::new(),
                    mod_api::MenuReplace::InPlace,
                )
                .unwrap()
                .is_some()
            );
            assert!(self.0.load(Ordering::Relaxed));
            assert_eq!(host.mod_command_raw().as_deref(), Some("open_menu"));
            mod_api::Flow::Cancel
        }

        fn player_container_open(
            &self,
            host: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::PlayerContainerOpenEvent<'_>,
        ) {
            assert_eq!(host.mod_command_raw(), None);
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let opened = Arc::new(AtomicBool::new(false));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "menus",
            Box::new(Menus(opened.clone())),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                game.as_guest(12, |game| assert!(game.run_command("open_menu")))
                    .unwrap();
            });
        },
    );
    assert!(opened.load(Ordering::Relaxed));
}

#[test]
#[ignore = "daily"]
fn nested_native_command_unwind_restores_the_outer_frame() {
    use crate::game::functions::Outcome;
    use horizon_client::datapack::{Function, FunctionLine};
    use mod_api::{CommandSource, PermissionLevel};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    struct Commands;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Commands {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event
                .commands
                .push(mod_api::Command::new("scoped <message:text>"));
        }

        fn run_mod_command(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            let raw = host.mod_command_raw();
            if raw.as_deref() == Some("scoped inner") {
                assert!(matches!(event.source, CommandSource::Console { .. }));
                panic!("nested listener panic");
            }
            assert!(matches!(
                event.source,
                CommandSource::Function { id, permission }
                    if id.to_string() == "test:outer" && *permission == PermissionLevel::Gamemasters
            ));
            match raw.as_deref() {
                Some("scoped outer") => {
                    let panic = catch_unwind(AssertUnwindSafe(|| {
                        host.commands()
                            .run_command("execute positioned 1 2 3 run scoped inner")
                    }))
                    .unwrap_err();
                    assert_eq!(panic.downcast_ref::<&str>(), Some(&"nested listener panic"));
                    assert_eq!(host.mod_command_raw().as_deref(), Some("scoped outer"));
                }
                Some("scoped return  value") => {}
                _ => panic!("unexpected raw command: {raw:?}"),
            }
            mod_api::Flow::Cancel
        }
    }

    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "scoped_commands",
            Box::new(Commands),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                let function = Function {
                    id: "test:outer".into(),
                    lines: vec![
                        FunctionLine::Command("scoped outer".into()),
                        FunctionLine::Command("return run scoped return  value".into()),
                    ],
                    parameters: Vec::new(),
                };
                assert_eq!(
                    game.run_function(&function, None, game.server_source())
                        .unwrap(),
                    Outcome::Value(1)
                );
                assert!(game.exec.functions.is_empty());
                let panic = catch_unwind(AssertUnwindSafe(|| {
                    game.execute_line("scoped inner", game.server_source())
                }))
                .unwrap_err();
                assert_eq!(panic.downcast_ref::<&str>(), Some(&"nested listener panic"));
                assert!(game.exec.native_command_input.is_none());
                assert!(game.exec.native_command_raw.is_none());
                assert!(game.command_source.is_none());
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn native_typed_commands_reach_listeners_after_parse_and_source_resolution() {
    use mod_api::{CommandArgumentValue as Value, CommandInvocation};
    struct Commands(
        Arc<Mutex<Vec<(bool, CommandInvocation)>>>,
        Arc<Mutex<Vec<Option<String>>>>,
    );
    impl Commands {
        fn record(&self, console: bool, command: &CommandInvocation) {
            if command.literals == ["typed", "give"] {
                let Some(Value::Integer(amount)) = command.argument("amount") else {
                    panic!("listener must receive an integer")
                };
                let Some(Value::Player(player)) = command.argument("who") else {
                    panic!("listener must receive a resolved player")
                };
                assert_ne!(*amount, 0);
                assert_ne!(player.uuid(), 0);
            }
            self.0.lock().unwrap().push((console, command.clone()));
        }
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Commands {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.extend([
                mod_api::Command::new("typed give <who:player> <amount:integer> [message:text]"),
                mod_api::Command::new("typed data <word:word> <number:number> <enabled:boolean> <item:item> <pos:block_pos>"),
                mod_api::Command::new("typed opt [value:integer]"),
                mod_api::Command::new("/set <x:word>"),
                mod_api::Command::new("typed repeat <value:player> <value:integer>"),
                mod_api::Command::new("typed at <pos:vec3>"),
                mod_api::Command::op("protected <who:player>", 4),
            ]);
        }
        fn run_mod_command(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            self.record(
                matches!(event.source, mod_api::CommandSource::Console { .. }),
                event.command,
            );
            self.1.lock().unwrap().push(host.mod_command_raw());
            mod_api::Flow::Cancel
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    let raws = Arc::new(Mutex::new(Vec::new()));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "typed_commands",
            Box::new(Commands(heard.clone(), raws.clone())),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                let other = game.player(13).unwrap();
                let acting = game.player(12).unwrap();
                game.as_guest(12, |game| {
                    for line in [
                        "typed give guest13 nope",
                        "typed give guest13",
                        "typed give missing 7",
                        "typed give @a 7",
                        "typed data word 1 maybe stone ~ ~ ~",
                        "typed data word NaN true stone ~ ~ ~",
                        "typed data word 1 true does_not_exist ~ ~ ~",
                        "typed opt 1 extra",
                    ] {
                        assert!(game.perform_native_command(12, 4, line), "{line}");
                    }
                    let random = game.world.random.state();
                    assert!(!game.perform_native_command(12, 0, "protected @r"));
                    assert_eq!(game.world.random.state(), random, "denied selectors must not resolve");
                    assert!(heard.lock().unwrap().is_empty(), "failed input must not reach listeners");
                    for line in [
                        "typed give guest13 37 hello  typed world",
                        "typed give @s -4",
                        "typed opt",
                        "typed opt 9",
                        "typed data word -1.25 true stone[minecraft:custom_name='\"Rock\"'] ~1 ~2 ~-3",
                        "typed data word 2 false dirt ^0 ^0 ^0",
                    ] {
                        assert!(game.perform_native_command(12, 4, line), "{line}");
                    }
                }).unwrap();
                game.spawn = Some(horizon_core::geometry::Vec3::new(10.5, 70.0, -2.5));
                game.yaw = 45.0;
                game.pitch = 30.0;
                for (line, key) in [
                    ("typed give guest13 nope", "parsing.int.expected"),
                    ("typed give missing 1", "argument.entity.notfound.player"),
                ] {
                    game.chat_capture = Some(Vec::new());
                    assert!(game.perform_native_console_command(line));
                    let output = game.chat_capture.take().unwrap();
                    assert_eq!(
                        output[0].plain(),
                        Text::translate(key, &[]).plain(),
                        "{line}"
                    );
                }
                assert!(game.perform_native_console_command("typed give @s 1"));
                assert_eq!(
                    heard.lock().unwrap().len(),
                    6,
                    "console has no source player"
                );
                assert!(game.perform_native_console_command("typed give guest13 11"));
                assert!(
                    game.perform_native_console_command("typed data console 3 true dirt ~1 ~2 ~3")
                );
                assert!(game.perform_native_console_command(
                    "typed data console 3 true dirt ^0.5 ^0.5 ^0.5"
                ));
                assert!(game.perform_native_console_command("typed repeat guest13 3"));
                assert!(game.perform_native_console_command("typed at 1 64.25 ~1"));
                // A point is three numbers: two, or text, is a parse error and is not heard
                // (the count of 12 heard lines below holds neither).
                game.perform_native_console_command("typed at 1 64.25");
                game.perform_native_console_command("typed at 1 up 3");
                assert!(game.command_source.is_none(), "console source restored");
                game.as_guest(12, |game| {
                    assert!(game.native_run_command("execute as guest13 run typed opt 13"))
                })
                .unwrap();
                let observations = heard.clone();
                let heard = heard.lock().unwrap();
                assert_eq!(heard.len(), 12);
                let first = &heard[0].1;
                assert_eq!(first.literals, ["typed", "give"]);
                let raws = raws.lock().unwrap();
                assert_eq!(
                    raws[0].as_deref(),
                    Some("typed give guest13 37 hello  typed world")
                );
                assert_eq!(raws[11].as_deref(), Some("typed opt 13"));
                assert_eq!(game.mod_command_raw(), None, "cleared after the listeners");
                assert_eq!(first.argument("who"), Some(&Value::Player(other)));
                assert_eq!(first.argument("amount"), Some(&Value::Integer(37)));
                assert_eq!(
                    first.argument("message"),
                    Some(&Value::String("hello  typed world".into()))
                );
                assert_eq!(heard[1].1.argument("who"), Some(&Value::Player(acting)));
                assert_eq!(heard[1].1.argument("amount"), Some(&Value::Integer(-4)));
                assert!(heard[1].1.argument("message").is_none());
                assert!(heard[2].1.arguments.is_empty());
                assert_eq!(heard[3].1.argument("value"), Some(&Value::Integer(9)));
                let data = &heard[4].1;
                assert_eq!(data.argument("word"), Some(&Value::String("word".into())));
                assert_eq!(data.argument("number"), Some(&Value::Number(-1.25)));
                assert_eq!(data.argument("enabled"), Some(&Value::Boolean(true)));
                assert_eq!(data.argument("pos"), Some(&Value::BlockPos([4, 66, 2])));
                let Some(Value::Item(item)) = data.argument("item") else {
                    panic!("typed item")
                };
                assert_eq!(
                    mod_api::__private::item_key_id(item.item()),
                    Some("minecraft:stone")
                );
                assert_eq!(item.count(), 1);
                assert!(item.components().is_some(), "command components retained");
                assert_eq!(heard[5].1.argument("enabled"), Some(&Value::Boolean(false)));
                assert_eq!(
                    heard[5].1.argument("pos"),
                    Some(&Value::BlockPos([3, 64, 5]))
                );
                assert!(heard[..6].iter().all(|(console, _)| !console));
                assert!(heard[6..].iter().all(|(console, _)| *console));
                assert_eq!(heard[6].1.argument("who"), Some(&Value::Player(other)));
                assert_eq!(heard[6].1.argument("amount"), Some(&Value::Integer(11)));
                assert_eq!(
                    heard[7].1.argument("pos"),
                    Some(&Value::BlockPos([11, 72, 0]))
                );
                assert_eq!(
                    heard[8].1.argument("pos"),
                    Some(&Value::BlockPos([10, 70, -3]))
                );
                assert_eq!(heard[9].1.arguments[0].value, Value::Player(other));
                assert_eq!(heard[9].1.argument("value"), Some(&Value::Integer(3)));
                // `1 64.25 ~1`: a whole x is a block centre (1.5), y is as typed, and `~1`
                // is one block from the console's z.
                assert_eq!(
                    heard[10].1.argument("pos"),
                    Some(&Value::Vec3([1.5, 64.25, -2.0]))
                );
                // Both guards go before the guest commands: the listener takes the raw lines' lock too.
                drop(heard);
                drop(raws);
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.permission = 4)
                    .unwrap();
                let inventory = game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .inventory
                    .clone();
                game.guest_command(12, "/set stone", None);
                game.guest_command(12, "typed opt 17", None);
                game.guest_command(12, "/give guest12 minecraft:stone 1", None);
                game.run_guest_commands();
                let heard = observations.lock().unwrap();
                assert_eq!(heard.len(), 14);
                assert_eq!(heard[12].1.literals, ["/set"]);
                assert_eq!(
                    heard[12].1.argument("x"),
                    Some(&Value::String("stone".into()))
                );
                assert_eq!(heard[13].1.literals, ["typed", "opt"]);
                assert_eq!(heard[13].1.argument("value"), Some(&Value::Integer(17)));
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory,
                    inventory
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn native_commands_keep_function_block_and_cart_sources() {
    use horizon_client::datapack::{Function, FunctionLine};
    use mod_api::{CommandSource, PermissionLevel as Permission};
    struct Commands(Arc<Mutex<Vec<CommandSource>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Commands {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.extend([
                mod_api::Command::new("origin"),
                mod_api::Command::op("denied", 4),
                mod_api::Command::new("unhandled"),
            ]);
        }
        fn run_mod_command(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            if event.command.literals == ["unhandled"] {
                return mod_api::Flow::Continue;
            }
            self.0.lock().unwrap().push(event.source.clone());
            host.commands()
                .feedback(mod_api::Text::literal("source answer"))
                .unwrap();
            mod_api::Flow::Cancel
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "origins",
            Box::new(Commands(heard.clone())),
        )]
        .into(),
        || {
            with_command_sources(|game| {
                game.command_block_tick(BlockPos::new(1, 64, 1));
                let Some(BlockEntity::CommandBlock(block)) =
                    game.world.block_entities.get(&(1, 64, 1))
                else {
                    panic!("block missing")
                };
                assert_eq!(block.success_count, 1);
                let source = heard.lock().unwrap()[0].clone();
                assert!(
                    matches!(source, CommandSource::CommandBlock { position: [1, 64, 1], level, .. } if level == game.dim.key())
                );
                assert_eq!(source.permission(), Permission::Gamemasters);
                assert!(game.perform_cart_command(99));
                assert_eq!(game.carts[0].command.success_count, 1);
                assert!(game.carts[0].command.last_output.is_some());
                assert!(
                    matches!(heard.lock().unwrap().last().unwrap(), CommandSource::CommandBlockMinecart { entity, .. } if entity.id() == 99)
                );
                game.chat_capture = Some(Vec::new());
                let mut function = Function {
                    id: "test:inner".into(),
                    lines: vec![
                        FunctionLine::Command("execute positioned 2 64 3 run origin".into()),
                        FunctionLine::Command("denied".into()),
                    ],
                    parameters: vec![],
                };
                game.ensure_datapacks();
                game.fns
                    .store
                    .functions
                    .insert(function.id.clone(), Arc::new(function.clone()));
                function.id = "test:outer".into();
                function.lines = vec![FunctionLine::Command("function test:inner".into())];
                let before = heard.lock().unwrap().len();
                game.run_function(&function, None, game.server_source())
                    .unwrap();
                assert_eq!(heard.lock().unwrap().len(), before + 1);
                assert!(
                    matches!(heard.lock().unwrap().last().unwrap(), CommandSource::Function { id, permission } if id.to_string() == "test:inner" && *permission == Permission::Gamemasters)
                );
                assert!(
                    game.chat_capture.take().unwrap().is_empty(),
                    "functions suppress both success and failure"
                );
                assert!(game.exec.functions.is_empty());
                game.ui.registries.permission = 4;
                assert!(!game.run_command("unhandled"));
                assert!(game.run_command(
                    "execute store result storage test:result value int 1 run origin"
                ));
                assert!(
                    game.run_command("execute if data storage test:result {value:1} run origin")
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn native_mod_command_failure_message_reports_error_and_zero_store_result() {
    struct Commands;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Commands {
        fn register_commands(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            // Outside a `run_mod_command` listener no failure is recorded.
            assert!(
                !host
                    .mod_command_fail(mod_api::Text::literal("Too early"))
                    .unwrap()
            );
            event.commands.extend([
                mod_api::Command::new("failcmd"),
                mod_api::Command::new("okcmd"),
                mod_api::Command::new("unhandledcmd"),
            ]);
        }

        fn run_mod_command(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            match event.command.literals.first().map(String::as_str) {
                Some("failcmd") => {
                    assert!(
                        host.mod_command_fail(mod_api::Text::literal("Custom failure reason"))
                            .unwrap()
                    );
                    // The first failure wins: a second call records nothing.
                    assert!(
                        !host
                            .mod_command_fail(mod_api::Text::literal("Later failure reason"))
                            .unwrap()
                    );
                    mod_api::Flow::Cancel
                }
                Some("okcmd") => mod_api::Flow::Cancel,
                _ => mod_api::Flow::Continue,
            }
        }
    }

    struct SecondListener(Arc<std::sync::atomic::AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SecondListener {
        fn run_mod_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            self.0.fetch_add(1, Ordering::Relaxed);
            mod_api::Flow::Continue
        }
    }

    let second_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    mod_platform::testing::with_mods(
        vec![
            mod_api::ModEntry::new("cmd_fail", Box::new(Commands)),
            mod_api::ModEntry::new("cmd_second", Box::new(SecondListener(second_calls.clone()))),
        ]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                game.ui.registries.permission = 4;

                // Loud failure: red failure feedback, no second listener dispatch.
                game.chat_capture = Some(Vec::new());
                assert!(!game.run_command("failcmd"));
                let loud = game.chat_capture.take().unwrap();
                assert_eq!(
                    loud,
                    vec![
                        Text::empty()
                            .append(Text::literal("Custom failure reason"))
                            .with_color(horizon_client::text::RED)
                    ]
                );
                assert_eq!(second_calls.load(Ordering::Relaxed), 0);

                // Silent failure: output suppressed, still fails.
                game.chat_capture = Some(Vec::new());
                assert!(!game.run_command_quietly("failcmd"));
                assert!(game.chat_capture.take().unwrap().is_empty());

                // `execute store result` and `execute store success` both write 0 on failure.
                assert!(game.run_command("data modify storage test:fail res set value 7"));
                assert!(game.run_command("data modify storage test:fail suc set value 7"));
                assert!(
                    !game.run_command(
                        "execute store result storage test:fail res int 1 run failcmd"
                    )
                );
                assert!(game.run_command("execute if data storage test:fail {res:0} run okcmd"));
                assert!(
                    !game.run_command(
                        "execute store success storage test:fail suc int 1 run failcmd"
                    )
                );
                assert!(game.run_command("execute if data storage test:fail {suc:0} run okcmd"));

                // Handled command without failure stays Ok(1).
                game.chat_capture = Some(Vec::new());
                assert!(
                    game.run_command("execute store result storage test:ok res int 1 run okcmd")
                );
                assert!(game.chat_capture.take().unwrap().is_empty());
                assert!(game.run_command("execute if data storage test:ok {res:1} run okcmd"));

                // Unhandled command without failure keeps unknown-command error and result 0.
                game.chat_capture = Some(Vec::new());
                assert!(!game.run_command("unhandledcmd"));
                let unknown = game.chat_capture.take().unwrap();
                assert_eq!(
                    unknown,
                    vec![
                        Text::empty()
                            .append(Text::tr("command.unknown.command", &[]))
                            .with_color(horizon_client::text::RED)
                    ]
                );
                assert_eq!(second_calls.load(Ordering::Relaxed), 1);
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn native_unauthorized_commands_never_reach_the_listener() {
    struct Commands(Arc<Mutex<Vec<mod_api::CommandInvocation>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Commands {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.extend([
                mod_api::Command::op("foo [value:integer]", 4),
                mod_api::Command::new("foo bar"),
                mod_api::Command::op("choice <a:integer>", 4),
                mod_api::Command::new("choice <a:integer> bar"),
                mod_api::Command::new("choice <b:word>"),
            ]);
        }
        fn run_mod_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            self.0.lock().unwrap().push(event.command.clone());
            mod_api::Flow::Cancel
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "commands",
        Box::new(Commands(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            super::super::native_item_places::tests::open_to_lan(game);
            game.register_native_commands();
            game.lan.as_mut().unwrap().hub.guests.push(player_guest());
            for line in ["foo", "foo 7", "foo nope"] {
                assert!(game.perform_native_command(1, 0, line));
            }
            assert!(
                heard.lock().unwrap().is_empty(),
                "denied usages must not call a mod"
            );
            assert!(game.perform_native_command(1, 0, "foo bar"));
            assert!(game.perform_native_command(1, 4, "foo"));
            assert!(game.perform_native_command(1, 4, "foo 7"));
            for line in ["choice 7", "choice 7 bar", "choice text"] {
                assert!(game.perform_native_command(1, 0, line));
            }
            let heard = heard.lock().unwrap();
            assert_eq!(heard.len(), 6);
            assert_eq!(heard[0].literals, ["foo", "bar"]);
            assert_eq!(heard[1].literals, ["foo"]);
            assert!(heard[1].arguments.is_empty());
            assert_eq!(heard[2].literals, ["foo"]);
            assert_eq!(
                heard[2].argument("value"),
                Some(&mod_api::CommandArgumentValue::Integer(7))
            );
            assert_eq!(heard[3].literals, ["choice"]);
            assert!(heard[3].argument("a").is_none());
            assert_eq!(
                heard[3].argument("b"),
                Some(&mod_api::CommandArgumentValue::String("7".into()))
            );
            assert_eq!(heard[4].literals, ["choice", "bar"]);
            assert_eq!(
                heard[4].argument("a"),
                Some(&mod_api::CommandArgumentValue::Integer(7))
            );
            assert_eq!(heard[5].literals, ["choice"]);
            assert_eq!(
                heard[5].argument("b"),
                Some(&mod_api::CommandArgumentValue::String("text".into()))
            );
        });
    });
}

#[test]
fn native_executable_permissions_do_not_follow_public_descendants() {
    for optional in [false, true] {
        for reverse in [false, true] {
            let admin = if optional {
                "foo [value:integer]"
            } else {
                "foo"
            };
            let mut commands = vec![
                mod_api::Command::op(admin, 4),
                mod_api::Command::new("foo bar"),
            ];
            if reverse {
                commands.reverse();
            }
            let (tree, _, problems) = tree(&commands);
            assert!(problems.is_empty(), "{problems:?}");
            let mut dispatcher = Dispatcher::new();
            register_dispatcher(
                &mut dispatcher,
                &tree,
                "native_mod_command",
                &HashMap::new(),
            );
            for permission in 0..=4 {
                let registries = horizon_client::command::Registries {
                    permission,
                    ..Default::default()
                };
                for line in ["foo", "foo bar", "foo 7"] {
                    let allowed =
                        line == "foo bar" || permission == 4 && (line == "foo" || optional);
                    assert_eq!(
                        dispatcher.parse(line, &registries).executable().is_ok(),
                        allowed,
                        "{commands:?}, level {permission}, {line}"
                    );
                }
            }
        }
    }
}

#[test]
fn native_public_prefixes_do_not_open_admin_children() {
    for reverse in [false, true] {
        let mut commands = vec![
            mod_api::Command::new("foo"),
            mod_api::Command::op("foo bar", 4),
        ];
        if reverse {
            commands.reverse();
        }
        let (tree, _, problems) = tree(&commands);
        assert!(problems.is_empty(), "{problems:?}");
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        for permission in 0..=4 {
            let registries = horizon_client::command::Registries {
                permission,
                ..Default::default()
            };
            assert!(dispatcher.parse("foo", &registries).executable().is_ok());
            assert_eq!(
                dispatcher
                    .parse("foo bar", &registries)
                    .executable()
                    .is_ok(),
                permission == 4
            );
        }
    }
}

#[test]
fn native_shared_executable_prefix_takes_its_lowest_usage_level() {
    for reverse in [false, true] {
        let mut commands = vec![
            mod_api::Command::op("foo [value:integer]", 4),
            mod_api::Command::op("foo", 2),
        ];
        if reverse {
            commands.reverse();
        }
        let (tree, _, problems) = tree(&commands);
        assert!(problems.is_empty(), "{problems:?}");
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        for permission in 0..=4 {
            let registries = horizon_client::command::Registries {
                permission,
                ..Default::default()
            };
            assert_eq!(
                dispatcher.parse("foo", &registries).executable().is_ok(),
                permission >= 2
            );
            assert_eq!(
                dispatcher.parse("foo 7", &registries).executable().is_ok(),
                permission == 4
            );
        }
    }
}

#[test]
fn native_rejected_usage_cannot_open_an_executable_prefix() {
    let (tree, _, problems) = tree(&[
        mod_api::Command::op("foo <value:integer>", 4),
        mod_api::Command::new("foo [value:word]"),
    ]);
    assert_eq!(problems.len(), 1);
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    for permission in 0..=4 {
        let registries = horizon_client::command::Registries {
            permission,
            ..Default::default()
        };
        assert!(dispatcher.parse("foo", &registries).executable().is_err());
        assert!(
            dispatcher
                .parse("foo hello", &registries)
                .executable()
                .is_err()
        );
        assert_eq!(
            dispatcher.parse("foo 7", &registries).executable().is_ok(),
            permission == 4
        );
    }
}

#[test]
fn a_command_takes_its_lowest_level() {
    let (t, levels, _) = tree(&[
        mod_api::Command::new("warp [name:word]"),
        mod_api::Command::op("warp set <name:word>", 2),
    ]);
    assert_eq!(levels["warp"], 0);
    assert!(t["children"]["warp"].get("permissions").is_none());
    let set = &t["children"]["warp"]["children"]["set"];
    assert_eq!(set["permissions"]["permission"]["level"], "gamemasters");
}

#[test]
fn bad_usages_and_vanilla_names_are_left_out() {
    let (t, levels, problems) = tree(&[
        mod_api::Command::new("give <x:integer>"),
        mod_api::Command::new("a [x:integer] <y:integer>"),
        mod_api::Command::new("b <x:text> <y:word>"),
        mod_api::Command::new("c <x:colour>"),
        mod_api::Command::new("<x:integer>"),
        mod_api::Command::new("b.d"),
        mod_api::Command::new("d <x:integer>"),
        mod_api::Command::new("d <x:word>"),
    ]);
    assert_eq!(problems.len(), 7, "{problems:?}");
    assert_eq!(levels.keys().collect::<Vec<_>>(), ["d"]);
    assert_eq!(
        t["children"]["d"]["children"]["x"]["parser"],
        "brigadier:integer"
    );
    let (none, levels, _) = tree(&[]);
    assert!(none.is_null() && levels.is_empty());
}

/// Brigadier's literals keep their case: Crash Utilities' `cu callItemClear` registers and runs
/// as written, and `cu callitemclear` doesn't.
#[test]
fn literal_words_keep_their_case() {
    let (t, levels, problems) = tree(&[mod_api::Command::new("cu callItemClear")]);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(levels.keys().collect::<Vec<_>>(), ["cu"]);
    assert_eq!(
        t["children"]["cu"]["children"]["callItemClear"]["type"],
        "literal"
    );
    let arguments = command_arguments();
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &t, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    let parsed = dispatcher.parse("cu callItemClear", &registries);
    let (context, _) = parsed.executable().expect("`cu callItemClear` runs");
    assert_eq!(context.literals, ["cu", "callItemClear"]);
    assert!(
        dispatcher
            .parse("cu callitemclear", &registries)
            .executable()
            .is_err()
    );
}

/// WorldEdit-style `//set`: the usage `/set <x:word>` (typed `//set` with the chat slash) is a
/// root literal `/set` with its argument, and the server dispatches it as typed.
#[test]
fn a_first_word_may_start_with_one_slash() {
    let (t, levels, problems) = tree(&[mod_api::Command::new("/set <x:word>")]);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(levels.keys().collect::<Vec<_>>(), ["/set"]);
    assert_eq!(t["children"]["/set"]["type"], "literal");
    assert_eq!(t["children"]["/set"]["children"]["x"]["type"], "argument");
    for refused in ["//x", "/", "/ <x:word>", "a /b", "a /"] {
        let (_, levels, problems) = tree(&[mod_api::Command::new(refused)]);
        assert!(levels.is_empty(), "{refused}");
        assert!(
            problems.len() == 1 && problems[0].contains("is not a command word"),
            "{refused}: {problems:?}"
        );
    }
    let arguments = command_arguments();
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &t, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    let parsed = dispatcher.parse("/set stone", &registries);
    let (context, _) = parsed.executable().expect("`//set stone` runs");
    assert_eq!(context.literals, ["/set"]);
    assert_eq!(context.get("x"), Some(&Arg::Str("stone".into())));
    assert!(
        dispatcher
            .parse("set stone", &registries)
            .executable()
            .is_err()
    );
}
