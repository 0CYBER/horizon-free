use super::*;
use crate::game::commands::Target;

#[test]
#[ignore = "daily"]
fn named_scores_follow_the_registered_target_holder_and_mutations() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();

    game.set_allow_commands(true);
    game.ensure_datapacks();
    game.fns.store.predicates.insert(
        "h270:min2".into(),
        serde_json::json!({
            "type": "minecraft:entity_scores", "entity": "this", "scores": {"pts": {"min": 2}}
        }),
    );
    assert!(game.run_command("scoreboard objectives add pts dummy"));
    let mut actors = Vec::new();
    for (index, score) in [Some(0), Some(2), None].into_iter().enumerate() {
        let uuid = [270, 1, 0, index as i32 + 1];
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double((3.5 + index as f64).to_bits()),
                    Tag::Double(200.0_f64.to_bits()),
                    Tag::Double(4.5_f64.to_bits()),
                ]),
            ),
            ("Health", Tag::Float(10.0_f32.to_bits())),
            ("NoAI", Tag::Byte(1)),
            ("NoGravity", Tag::Byte(1)),
        ]);
        let id = game.load_mob(tag, None).unwrap();
        assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
        let holder = game.holder_name(Target::Mob(id)).unwrap();
        assert_eq!(holder, horizon_client::save::uuid_text(uuid));
        if let Some(score) = score {
            assert!(game.run_command(&format!("scoreboard players set {holder} pts {score}")));
        }
        assert_eq!(
            game.score.board.score(&holder, "pts").map(|s| s.value),
            score
        );
        actors.push((id, holder));
    }
    let time = game.world.game_time;
    let matches = |game: &mut Game<'_>, id| {
        let mut source = game.player_source();
        source.entity = Some(Target::Mob(id));
        source.pos = game.target_position(Target::Mob(id)).unwrap();
        game.command_source = Some(source);
        let result = game.check_predicate("h270:min2").unwrap();
        game.command_source = None;
        result
    };
    assert!(!matches(&mut game, actors[0].0));
    assert!(matches(&mut game, actors[1].0));
    assert!(!matches(&mut game, actors[2].0));
    for (index, score, expected) in [(0, 3, true), (1, 1, false)] {
        let (id, holder) = &actors[index];
        assert!(game.run_command(&format!("scoreboard players set {holder} pts {score}")));
        assert_eq!(
            game.score.board.score(holder, "pts").map(|s| s.value),
            Some(score)
        );
        assert_eq!(matches(&mut game, *id), expected);
    }
    assert!(!matches(&mut game, actors[2].0));
    assert!(game.score.board.score(&actors[2].1, "pts").is_none());
    assert_eq!(game.world.game_time, time);
}
#[test]
#[ignore = "daily"]
fn folder_metadata_rejection_reaches_actual_function_commands() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    let dir = std::env::temp_dir().join(format!(
        "horizon-game-folder-metadata-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let cases = [
        ("broken", Some("{"), false),
        ("root_empty", Some("{}"), false),
        ("root_array", Some("[]"), false),
        ("pack_empty", Some(r#"{"pack":{}}"#), false),
        ("pack_string", Some(r#"{"pack":"bad"}"#), false),
        ("missing", None, false),
        (
            "full",
            Some(
                r#"{"pack":{"description":"full","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#,
            ),
            true,
        ),
        (
            "description",
            Some(r#"{"pack":{"description":"description only"}}"#),
            true,
        ),
    ];
    for (name, metadata, _) in cases {
        let pack = dir.join("datapacks").join(name);
        std::fs::create_dir_all(pack.join("data/h146/function")).unwrap();
        std::fs::write(
            pack.join(format!("data/h146/function/{name}.mcfunction")),
            format!("scoreboard players set {name} h146 17\n"),
        )
        .unwrap();
        if let Some(metadata) = metadata {
            std::fs::write(pack.join("pack.mcmeta"), metadata).unwrap();
        }
    }
    game.world_root = dir.clone();
    let run = |game: &mut Game<'_>, line: &str| {
        game.exec = ExecState::default();
        let source = game.player_source();
        game.execute_line(line, source)
    };
    run(&mut game, "scoreboard objectives add h146 dummy").unwrap();
    let clock = game.world.game_time;
    for reload in [false, true] {
        for (name, _, _) in cases {
            run(
                &mut game,
                &format!("scoreboard players set {name} h146 -99"),
            )
            .unwrap();
        }
        game.reload_datapacks(reload, &game.level.enabled_features.clone())
            .unwrap();
        for (name, _, valid) in cases {
            assert_eq!(game.score.board.score(name, "h146").unwrap().value, -99);
            let result = run(&mut game, &format!("function h146:{name}"));
            // Intended old failure: a malformed pack's valid function executes.
            assert_eq!(result.is_ok(), valid, "{name}, reload={reload}");
            assert_eq!(
                game.score.board.score(name, "h146").unwrap().value,
                if valid { 17 } else { -99 }
            );
            assert_eq!(
                game.fns
                    .store
                    .functions
                    .contains_key(&format!("h146:{name}")),
                valid
            );
            assert_eq!(
                game.ui
                    .registries
                    .functions
                    .contains(&format!("h146:{name}")),
                valid
            );
            assert_eq!(
                game.fns
                    .packs
                    .iter()
                    .any(|p| p.id == format!("file/{name}")),
                valid
            );
        }
    }
    assert_eq!(game.world.game_time, clock);
    std::fs::remove_dir_all(dir).unwrap();
}
