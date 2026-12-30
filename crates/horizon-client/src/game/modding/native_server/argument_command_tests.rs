#[test]
#[ignore = "daily"]
fn mod_command_feedback_broadcast_reaches_operators_and_respects_silence() {
    use super::super::commands::execute::Source;
    use horizon_client::gamerules::Value as RuleValue;
    struct BroadcastMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for BroadcastMod {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.extend([
                mod_api::Command::new("announce"),
                mod_api::Command::new("announce_quietly"),
            ]);
        }
        fn run_mod_command(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            match event.command.literals.first().map(String::as_str) {
                Some("announce") => {
                    host.commands()
                        .feedback_broadcast(mod_api::Text::literal("Disbanded team"))
                        .unwrap();
                    mod_api::Flow::Cancel
                }
                Some("announce_quietly") => {
                    host.commands()
                        .feedback(mod_api::Text::literal("Quiet line"))
                        .unwrap();
                    mod_api::Flow::Cancel
                }
                _ => mod_api::Flow::Continue,
            }
        }
    }
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("broadcast", Box::new(BroadcastMod))].into(),
        || {
            with_command_sources(|game| {
                game.build_registries();
                game.register_native_commands();

                // Quiet feedback queues no admin broadcast.
                game.admin_feedback.clear();
                game.as_guest(12, |game| {
                    assert!(game.run_command("announce_quietly"));
                })
                .unwrap();
                assert!(game.admin_feedback.is_empty());

                // Broadcast feedback queues an admin line for operators.
                assert!(
                    game.ui
                        .rules
                        .set("send_command_feedback", RuleValue::Bool(true))
                );
                assert!(
                    game.ui
                        .rules
                        .set("log_admin_commands", RuleValue::Bool(true))
                );
                game.admin_feedback.clear();
                game.as_guest(12, |game| {
                    assert!(game.run_command("announce"));
                })
                .unwrap();
                assert_eq!(game.admin_feedback.len(), 1);
                let (ref line, to_ops, _) = game.admin_feedback[0];
                assert!(to_ops);
                assert_eq!(line.translation_key(), Some("chat.type.admin"));

                // Silent source suppresses both source feedback and admin broadcast.
                game.admin_feedback.clear();
                game.chat_capture = Some(Vec::new());
                let silent = Source {
                    silent: true,
                    ..game.player_source()
                };
                game.with_source(silent, |game| {
                    game.native_feedback_broadcast(Text::literal("hidden"));
                });
                assert!(game.chat_capture.take().unwrap().is_empty());
                assert!(game.admin_feedback.is_empty());

                // Command block with send_command_feedback off still honours
                // command_block_output and log_admin_commands independently.
                game.admin_feedback.clear();
                assert!(
                    game.ui
                        .rules
                        .set("send_command_feedback", RuleValue::Bool(false))
                );
                assert!(
                    game.ui
                        .rules
                        .set("command_block_output", RuleValue::Bool(true))
                );
                assert!(
                    game.ui
                        .rules
                        .set("log_admin_commands", RuleValue::Bool(true))
                );
                if let Some(BlockEntity::CommandBlock(block)) =
                    game.world.block_entities.get_mut(&(1, 64, 1))
                {
                    block.track_output = true;
                    block.last_output = None;
                }
                let block_source = Source {
                    block: Some((1, 64, 1)),
                    silent: false,
                    ..game.server_source()
                };
                game.with_source(block_source, |game| {
                    game.native_feedback_broadcast(Text::literal("Block announced"));
                });
                if let Some(BlockEntity::CommandBlock(block)) =
                    game.world.block_entities.get(&(1, 64, 1))
                {
                    assert!(
                        block.last_output.is_none(),
                        "send_command_feedback off suppresses block last_output"
                    );
                }
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn mod_command_invocation_reports_executor_entity_rotation_and_player() {
    type Heard = Arc<std::sync::Mutex<Vec<mod_api::CommandInvocation>>>;
    struct Probe(Heard);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.extend([mod_api::Command::new("execprobe")]);
        }
        fn run_mod_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            if event.command.literals.first().map(String::as_str) == Some("execprobe") {
                self.0.lock().unwrap().push(event.command.clone());
                return mod_api::Flow::Cancel;
            }
            mod_api::Flow::Continue
        }
    }
    let heard: Heard = Arc::default();
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "execprobe",
            Box::new(Probe(heard.clone())),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();

                // Console starts with no entity and zero rotation.
                assert!(game.native_run_command("execprobe"));
                // `execute as <player> rotated <yaw> <pitch>` sets entity, player, and rotation.
                assert!(game.native_run_command("execute as guest12 rotated 45 -15 run execprobe"));

                let guest12 = game.player(12).unwrap();
                let heard = heard.lock().unwrap();
                assert_eq!(heard.len(), 2);

                assert_eq!(heard[0].entity, None);
                assert_eq!(heard[0].player(), None);
                assert_eq!(heard[0].rotation, [0.0, 0.0]);

                assert_eq!(heard[1].entity, Some(guest12.entity()));
                assert_eq!(heard[1].player(), Some(guest12));
                assert_eq!(heard[1].rotation, [45.0, -15.0]);
            });
        },
    );
}

/// A test mod's account argument: one token, so `*` and `**` are taken as typed.
struct TokenArgument;

impl mod_api::CommandArgumentType for TokenArgument {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Word
    }

    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        _: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        Vec::new()
    }
}

#[test]
fn a_token_argument_goes_out_as_a_word_and_is_read_as_a_token_by_the_server() {
    let arguments: CommandArguments = HashMap::from([(
        "test:account".into(),
        Arc::new(TokenArgument) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (tree, _, problems) = super::command_tree(
        &[mod_api::Command::new(
            "eco give <who:token:test:account> <amount:integer>",
        )],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let who = &tree["children"]["eco"]["children"]["give"]["children"]["who"];
    assert_eq!(who["parser"], "brigadier:string");
    assert_eq!(who["properties"]["type"], "word");
    assert_eq!(who["token"], true);
    // The same type without the prefix stays a word.
    let (plain, _, problems) = super::command_tree(
        &[mod_api::Command::new("eco give <who:test:account>")],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    assert!(plain["children"]["eco"]["children"]["give"]["children"]["who"]["token"].is_null());
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    let parsed = dispatcher.parse("eco give ** 7", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("who"),
        Some(&Arg::Custom {
            kind: "test:account".into(),
            value: "**".into(),
        })
    );
}

/// A test mod's identifier-shaped argument: accepts vanilla identifiers mid-command.
struct ModifierIdArgument;

impl mod_api::CommandArgumentType for ModifierIdArgument {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Id
    }

    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        prefix: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        ["tconstruct:haste", "tconstruct:luck"]
            .into_iter()
            .filter(|id| id.starts_with(prefix))
            .map(mod_api::CommandSuggestion::new)
            .collect()
    }
}

#[test]
fn an_id_custom_argument_sends_resource_location_parser_and_completes_mid_command() {
    let arguments: CommandArguments = HashMap::from([(
        "test:modifier".into(),
        Arc::new(ModifierIdArgument) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (tree, _, problems) = super::command_tree(
        &[mod_api::Command::new(
            "modifier apply <mod:test:modifier> <level:integer>",
        )],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let node = &tree["children"]["modifier"]["children"]["apply"]["children"]["mod"];
    assert_eq!(node["parser"], "minecraft:resource_location");
    assert!(node["properties"].is_null());
    assert_eq!(node["custom_argument"], "test:modifier");
    assert_eq!(node["suggestions"], "minecraft:ask_server");

    // `token:` only applies to Word types.
    let (_, _, token_problems) = super::command_tree(
        &[mod_api::Command::new(
            "modifier apply <mod:token:test:modifier>",
        )],
        |_| false,
        &arguments,
    );
    assert_eq!(token_problems.len(), 1);
    assert!(token_problems[0].contains("needs a Word type"));

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    let parsed = dispatcher.parse("modifier apply tconstruct:haste 2", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("mod"),
        Some(&Arg::Custom {
            kind: "test:modifier".into(),
            value: "tconstruct:haste".into(),
        })
    );
    assert_eq!(context.get("level"), Some(&Arg::Int(2)));

    let typed = "modifier apply tconstruct:h";
    let parse = dispatcher.parse(typed, &registries);
    let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(range, ("modifier apply ".len(), typed.len()));
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["tconstruct:haste"]
    );
}

/// A type whose completion mixes one the text can hold with one it cannot.
struct MixedOffsets;

impl mod_api::CommandArgumentType for MixedOffsets {
    fn kind(&self) -> mod_api::CommandArgumentKind {
        mod_api::CommandArgumentKind::Greedy
    }

    fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(
        &self,
        _: Option<&mod_api::CommandSender>,
        prefix: &str,
    ) -> Vec<mod_api::CommandSuggestion> {
        vec![
            mod_api::CommandSuggestion::new("stone").replacing_from(0),
            mod_api::CommandSuggestion::new("dirt").replacing_from(prefix.len() + 1),
        ]
    }
}

#[test]
fn a_suggestion_with_an_offset_past_the_text_is_refused_and_the_others_stay() {
    let arguments: CommandArguments = HashMap::from([(
        "test:mixed".into(),
        Arc::new(MixedOffsets) as Arc<dyn mod_api::CommandArgumentType>,
    )]);
    let (tree, _, problems) = super::command_tree(
        &[mod_api::Command::new("fill <blocks:test:mixed>")],
        |_| false,
        &arguments,
    );
    assert!(problems.is_empty(), "{problems:?}");
    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries::default();
    let typed = "fill st";
    let parse = dispatcher.parse(typed, &registries);
    let (_, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
    assert_eq!(
        suggestions
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["stone"],
        "the suggestion past the typed text is left out, never applied"
    );
}

#[test]
fn resource_and_mod_id_kinds_accept_only_known_ids() {
    let mut arguments = command_arguments();
    // The test process loads no package: stand in for one the way `command_arguments` does.
    arguments.insert(
        argument_kinds::MOD_ID.into(),
        Arc::new(mod_api::ChoiceArgument::new(["demo"])),
    );
    let (tree, _, problems) = super::command_tree(
        &[
            mod_api::Command::new("spawnof <kind:resource:minecraft:entity_type>"),
            mod_api::Command::new("about <id:mod_id>"),
            mod_api::Command::new("bad <kind:resource:NotOk>"),
            mod_api::Command::new("worse <kind:resource:a:b:c>"),
            mod_api::Command::new("worst <kind:resource:a/b:c>"),
        ],
        |_| false,
        &arguments,
    );
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(
        problems
            .iter()
            .all(|p| p.contains("is not a `namespace:path` resource location")),
        "{problems:?}"
    );
    for refused in ["bad", "worse", "worst"] {
        assert!(tree["children"].get(refused).is_none(), "{refused}");
    }
    let kind = &tree["children"]["spawnof"]["children"]["kind"];
    assert_eq!(kind["parser"], "minecraft:resource_key");
    assert_eq!(
        kind["properties"],
        json!({"registry": "minecraft:entity_type"})
    );
    assert_eq!(
        tree["children"]["about"]["children"]["id"]["custom_argument"],
        argument_kinds::MOD_ID
    );

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
    let registries = horizon_client::command::Registries {
        entity_types: vec!["minecraft:zombie".into()],
        ..Default::default()
    };
    let parsed = dispatcher.parse("spawnof minecraft:zombie", &registries);
    let (context, _) = parsed.executable().unwrap();
    assert_eq!(
        context.get("kind"),
        Some(&Arg::Resource("minecraft:zombie".into()))
    );
    for refused in ["spawnof minecraft:nope", "about no_such_mod"] {
        assert!(
            dispatcher.parse(refused, &registries).executable().is_err(),
            "{refused}"
        );
    }
    let parsed = dispatcher.parse("about demo", &registries);
    let (context, _) = parsed.executable().unwrap();
    let Some(Arg::Custom { kind, value }) = context.get("id").cloned() else {
        panic!("a mod id parses as the built-in custom kind");
    };
    assert_eq!(
        custom_value(&kind, value),
        mod_api::CommandArgumentValue::String("demo".into()),
        "a loaded mod id reaches the mod as its plain string"
    );
}

#[test]
fn resource_or_tag_argument_parses_completes_and_delivers_entered_form() {
    let (tree, _, problems) = tree(&[
        mod_api::Command::new("biome <target:resource_or_tag:minecraft:worldgen/biome>"),
        mod_api::Command::new("bad_rot <target:resource_or_tag:NotARegistry>"),
    ]);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("is not a `namespace:path` resource location"),
        "{problems:?}"
    );
    assert!(tree["children"].get("bad_rot").is_none());
    let target = &tree["children"]["biome"]["children"]["target"];
    assert_eq!(target["parser"], "minecraft:resource_or_tag_key");
    assert_eq!(
        target["properties"],
        json!({"registry": "minecraft:worldgen/biome"})
    );

    let mut dispatcher = Dispatcher::new();
    register_dispatcher(
        &mut dispatcher,
        &tree,
        "native_mod_command",
        &HashMap::new(),
    );
    let registries = horizon_client::command::Registries::from_export(&json!({
        "by_registry": {
            "minecraft:worldgen/biome": {
                "ids": ["minecraft:plains", "minecraft:desert"],
                "tags": ["minecraft:is_ocean"],
            }
        }
    }));

    // Entry id (canonicalised when namespace omitted) -> tag: false
    for (input, expected) in [
        ("biome minecraft:plains", "minecraft:plains"),
        ("biome plains", "minecraft:plains"),
        ("biome mymod:custom_biome", "mymod:custom_biome"),
    ] {
        let parsed = dispatcher.parse(input, &registries);
        let (context, _) = parsed.executable().unwrap();
        let Some(Arg::Resource(raw)) = context.get("target") else {
            panic!("expected resource arg for {input}");
        };
        assert_eq!(
            resource_or_tag_value(raw).unwrap(),
            mod_api::CommandArgumentValue::ResourceOrTag {
                tag: false,
                id: mod_api::Identifier::parse(expected).unwrap(),
            },
            "{input}"
        );
    }

    // Tag (with `#`, canonicalised when namespace omitted) -> tag: true, id without `#`
    for (input, expected) in [
        ("biome #minecraft:is_ocean", "minecraft:is_ocean"),
        ("biome #is_ocean", "minecraft:is_ocean"),
        ("biome #mymod:cold", "mymod:cold"),
    ] {
        let parsed = dispatcher.parse(input, &registries);
        let (context, _) = parsed.executable().unwrap();
        let Some(Arg::Resource(raw)) = context.get("target") else {
            panic!("expected resource tag arg for {input}");
        };
        assert_eq!(
            resource_or_tag_value(raw).unwrap(),
            mod_api::CommandArgumentValue::ResourceOrTag {
                tag: true,
                id: mod_api::Identifier::parse(expected).unwrap(),
            },
            "{input}"
        );
    }

    // Invalid text is refused.
    for refused in [
        "biome",
        "biome BadUpper",
        "biome #BadUpper",
        "biome a:b:c",
        "biome #a:b:c",
    ] {
        assert!(
            dispatcher.parse(refused, &registries).executable().is_err(),
            "{refused} should be refused"
        );
    }
    // Bare `#` parses as `#minecraft:` in vanilla's key-only parser (so `#` still completes),
    // and value conversion refuses the empty path before a listener runs.
    assert!(resource_or_tag_value("#minecraft:").is_err());

    // Completion offers both `#tags` and entry ids of the named registry.
    let parse = dispatcher.parse("biome ", &registries);
    let offered: Vec<String> = dispatcher
        .client_suggestions(&parse, "biome ".len(), &registries)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert!(
        offered.contains(&"#minecraft:is_ocean".to_owned()),
        "expected tag completion in {offered:?}"
    );
    assert!(
        offered.contains(&"minecraft:plains".to_owned()),
        "expected entry completion in {offered:?}"
    );
    assert!(
        offered.contains(&"minecraft:desert".to_owned()),
        "expected entry completion in {offered:?}"
    );

    let tag_parse = dispatcher.parse("biome #", &registries);
    let tag_offered: Vec<String> = dispatcher
        .client_suggestions(&tag_parse, "biome #".len(), &registries)
        .1
        .into_iter()
        .map(|s| s.text)
        .collect();
    assert_eq!(tag_offered, vec!["#minecraft:is_ocean"]);
}

/// A `resource_or_tag:<registry>` usage reaches `run_mod_command` end to end: the
/// dispatcher parse, `resolve_native_command`'s conversion and the hook's argument.
#[test]
#[ignore = "daily"]
fn resource_or_tag_argument_reaches_run_mod_command() {
    struct Biomes(Arc<Mutex<Vec<mod_api::CommandArgumentValue>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Biomes {
        fn register_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.push(mod_api::Command::new(
                "biome <target:resource_or_tag:minecraft:worldgen/biome>",
            ));
        }

        fn run_mod_command(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            let Some(value) = event.command.argument("target") else {
                panic!("expected a target argument");
            };
            self.0.lock().unwrap().push(value.clone());
            mod_api::Flow::Cancel
        }
    }

    let heard = Arc::new(Mutex::new(Vec::new()));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "biomes",
            Box::new(Biomes(heard.clone())),
        )]
        .into(),
        || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.register_native_commands();
                assert!(game.perform_native_console_command("biome #is_ocean"));
                assert!(game.perform_native_console_command("biome plains"));
                // An empty tag path is refused in conversion, before the listener runs:
                // the captured values below stay at the two deliveries above.
                game.perform_native_console_command("biome #minecraft:");
            })
        },
    );
    assert_eq!(
        *heard.lock().unwrap(),
        [
            mod_api::CommandArgumentValue::ResourceOrTag {
                tag: true,
                id: mod_api::Identifier::parse("minecraft:is_ocean").unwrap(),
            },
            mod_api::CommandArgumentValue::ResourceOrTag {
                tag: false,
                id: mod_api::Identifier::parse("minecraft:plains").unwrap(),
            },
        ]
    );
}
