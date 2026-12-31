#[test]
#[ignore = "daily"]
fn gamerule_feedback_uses_short_ids_without_changing_registry_identity() {
    use super::{Arg, Context};
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::{
        command::ParsedArg,
        gamerules::{GameRules, Rule, RuleRegistry, Value},
    };
    use std::sync::Arc;
    with_game(|game| {
        let registry = RuleRegistry::with_mod_rules(
            &["test:feedback".into()],
            &[Rule {
                name: "test:spawn_monsters".into(),
                category: "test:feedback".into(),
                default: Value::Bool(true),
                min: 0,
                max: 0,
            }],
        )
        .unwrap();
        game.ui.rules = GameRules::with_registry(Arc::new(registry), &[]);
        for (input, display, stored) in [
            (
                "spawn_monsters",
                "spawn_monsters",
                "minecraft:spawn_monsters",
            ),
            (
                "minecraft:spawn_monsters",
                "spawn_monsters",
                "minecraft:spawn_monsters",
            ),
            (
                "test:spawn_monsters",
                "test:spawn_monsters",
                "test:spawn_monsters",
            ),
        ] {
            game.ui.rules.set(stored, Value::Bool(true));
            let mut context = Context {
                root: 0,
                nodes: Vec::new(),
                args: Vec::new(),
                command: None,
                range: (0, 0),
                child: None,
                literals: vec!["gamerule".into(), input.into()],
            };
            game.chat_capture = Some(Vec::new());
            assert_eq!(game.cmd_gamerule(&context).unwrap(), 1);
            let lines = game.chat_capture.take().unwrap();
            assert_eq!(lines.len(), 1);
            let component = lines[0].component();
            assert_eq!(component["translate"], "commands.gamerule.query");
            assert_eq!(component["with"][0]["text"], display);
            context.args.push(ParsedArg {
                name: "value".into(),
                value: Arg::Bool(false),
                range: (0, 0),
            });
            game.chat_capture = Some(Vec::new());
            assert_eq!(game.cmd_gamerule(&context).unwrap(), 0);
            let lines = game.chat_capture.take().unwrap();
            assert_eq!(lines.len(), 1);
            let component = lines[0].component();
            assert_eq!(component["translate"], "commands.gamerule.set");
            assert_eq!(component["with"][0]["text"], display);
            let error = game.cmd_gamerule(&context).unwrap_err();
            assert_eq!(error.key, "commands.gamerule.not_set");
            assert_eq!(error.message.component()["with"][0]["text"], display);
            assert_eq!(game.ui.rules.get(stored), Some(Value::Bool(false)));
            assert_eq!(game.ui.rules.rule(input).unwrap().name, stored);
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_silent_source_drops_query_results_but_still_stores_them() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("time set 1234"));
    assert!(game.run_command("scoreboard objectives add q dummy"));
    let queries = [
        "time query time",
        "time query day",
        "time query day repetition",
        "time query gametime",
        "seed",
        "gamerule keep_inventory",
        "difficulty",
        "list",
        "help kill",
    ];
    // A function's source (silent, like `run_command_quietly`) is told nothing.
    for command in queries {
        game.chat_capture = Some(Vec::new());
        assert!(game.run_command_quietly(command), "{command}");
        let lines = game.chat_capture.take().unwrap();
        assert!(lines.is_empty(), "{command}: {:?}", lines[0].plain());
    }
    // The player's own source still sees each result.
    for command in queries {
        game.chat_capture = Some(Vec::new());
        assert!(game.run_command(command), "{command}");
        assert_eq!(game.chat_capture.take().unwrap().len(), 1, "{command}");
    }
    // The result still reaches `execute store`.
    assert!(game.run_command_quietly("execute store result score #t q run time query day"));
    game.chat_capture = Some(Vec::new());
    assert!(game.run_command("scoreboard players get #t q"));
    let lines = game.chat_capture.take().unwrap();
    assert!(lines[0].plain().contains("1234"), "{:?}", lines[0].plain());
}
