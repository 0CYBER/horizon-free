#[test]
#[ignore = "daily"]
fn function_frames_restore_outer_frame() {
    use horizon_client::datapack::FunctionLine;

    let mut ran = false;
    with_game(|game| {
        ran = true;
        let inner = Function {
            id: "test:inner".into(),
            lines: vec![FunctionLine::Command("return 1".into())],
            parameters: vec![],
        };
        game.exec.functions.push("test:outer".into());
        let source = game.server_source();
        game.run_function(&inner, None, source).unwrap();
        assert_eq!(game.exec.functions, ["test:outer"]);
        game.exec.functions.clear();
        game.run_function(&inner, None, source).unwrap();
        assert!(game.exec.functions.is_empty());
    });
    assert!(ran, "the prepared-resource fixture must run this case");
}

#[test]
#[ignore = "daily"]
fn refused_item_key_reload_keeps_previous_world_generation() {
    use mod_api::{Hooks, ModEntry, Registrar, RegistrationContext};

    struct MissingItem;
    #[mod_api::__subscriptions]
    impl Hooks for MissingItem {
        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            registrar.block_key("minecraft:stone");
            registrar.item_key("reload_test:missing");
        }
    }

    crate::game::native_entity_refs::tests::with_game(|game| {
        let root = std::env::temp_dir().join(format!("reload-atomicity-{}", std::process::id()));
        let pack = root.join("datapacks/candidate");
        let tags = pack.join("data/reload_test/tags/block");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), serde_json::to_vec(&serde_json::json!({
            "pack": {"description": "atomic reload", "min_format": horizon_core::version::DATA_PACK_FORMAT, "max_format": horizon_core::version::DATA_PACK_FORMAT}
        })).unwrap()).unwrap();
        std::fs::write(
            tags.join("candidate.json"),
            br#"{"values":["minecraft:stone"]}"#,
        )
        .unwrap();
        game.world_root = root.clone();
        game.set_allow_commands(true);
        // Establish the live pack generation before injecting a refused candidate.
        // Mod declarations are load-bound; replacing them cannot be used to test
        // a subsequent successful reload of the same live worker registry.
        game.reload_datapacks(true, &[]).unwrap();
        assert!(game.items().block_tags["reload_test:candidate"].contains("minecraft:stone"));
        assert!(game.run_command("datapack disable \"file/candidate\""));
        assert!(game.run_command("datapack enable \"file/candidate\""));
        let live_stone = mod_platform::__private::part_tests::block_key("minecraft:stone");
        assert_eq!(
            super::super::native_world_read::block_in_tag(live_stone, "reload_test:candidate"),
            Some(true)
        );
        crate::game::api_values::install_parts(&[ModEntry::new(
            "reload_test",
            Box::new(MissingItem),
        )])
        .unwrap();
        // Resolve candidate metadata without rebinding the live worker registry.
        let (registry, _) =
            horizon_world::level::data::load_registry_with_flags(&game.options.resources).unwrap();
        crate::game::api_values::resolve_block_definitions(&registry).unwrap();
        let stone = mod_platform::__private::part_tests::block_key("minecraft:stone");
        let old_tag = super::super::native_world_read::block_in_tag(stone, "reload_test:candidate");
        let old_context = game.loop_context.clone();
        let old_root = game.options.resources.clone();
        let old_data = game.pack.data_source.clone();
        let old_tables = game.world_tables.as_ref().map(|tables| tables as *const _);
        let old_generation = game.damage_tag_generation;
        let old_enabled = game.fns.enabled.clone();
        let error = game.reload_datapacks(true, &[]).err().unwrap();
        assert!(error.to_string().contains("reload_test:missing"));
        assert_eq!(game.options.resources, old_root);
        assert!(game.pack.data_source.same_generation(&old_data));
        assert!(Arc::ptr_eq(&game.loop_context, &old_context));
        assert_eq!(
            old_tables,
            game.world_tables.as_ref().map(|tables| tables as *const _)
        );
        assert_eq!(game.damage_tag_generation, old_generation);
        assert_eq!(game.fns.enabled, old_enabled);
        assert_eq!(
            super::super::native_world_read::block_in_tag(stone, "reload_test:candidate"),
            old_tag
        );
        let settings = game.level.data_packs.clone();
        let enabled = game.fns.enabled.clone();
        let context = game.loop_context.clone();
        let generation = game.damage_tag_generation;
        assert!(!game.run_command("datapack disable \"file/candidate\""));
        assert_eq!(game.fns.enabled, enabled);
        assert_eq!(game.level.data_packs, settings);
        assert!(Arc::ptr_eq(&game.loop_context, &context));
        assert_eq!(game.damage_tag_generation, generation);
        assert!(game.items().block_tags["reload_test:candidate"].contains("minecraft:stone"));
        let _ = std::fs::remove_dir_all(root);
    });
}

#[test]
#[ignore = "daily"]
fn pack_changes_publish_the_new_zip_generation_for_template_reads() {
    use std::{io::Write, path::PathBuf};
    use {
        horizon_core::{nbt, nbt::Limits},
        horizon_world::compression::Compression,
    };
    let root = std::env::temp_dir().join(format!(
        "template-pack-change-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("datapacks")).unwrap();
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let scratch = Scratch(root);
    let archive = scratch.0.join("datapacks/templates.zip");
    let template = |marker: &str| {
        let named = nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::String(marker.into()))]),
        };
        Compression::Gzip
            .encode(&nbt::write_named(&named, Limits::templates()).unwrap())
            .unwrap()
    };
    let publish = |marker: &str| {
        let bytes = template(marker);
        let next = archive.with_extension("next");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&next).unwrap());
        zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"pack":{"description":"Template test"}}"#)
            .unwrap();
        zip.start_file(
            "data/generation_test/structure/probe.nbt",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&bytes).unwrap();
        zip.finish().unwrap();
        std::fs::rename(next, &archive).unwrap();
    };
    publish("old");
    let mut ran = false;
    crate::game::native_entity_refs::tests::with_game(|game| {
        ran = true;
        game.world_root = scratch.0.clone();
        game.set_allow_commands(true);
        game.reload_datapacks(false, &[]).unwrap();
        let marker = |game: &mut Game<'_>| {
            game.template_entry("generation_test:probe")
                .and_then(|entry| entry.tag.get("marker").cloned())
        };
        assert_eq!(marker(game), Some(Tag::String("old".into())));
        publish("new");
        assert!(game.run_command("datapack disable \"file/templates.zip\""));
        assert_eq!(marker(game), None);
        assert!(game.run_command("datapack enable \"file/templates.zip\""));
        assert_eq!(marker(game), Some(Tag::String("new".into())));

        let builtin = "minecraft:village/plains/houses/plains_small_house_7";
        assert!(game.template_entry(builtin).is_some());
        let upper = scratch.0.join("datapacks/upper");
        std::fs::create_dir_all(&upper).unwrap();
        std::fs::write(
            upper.join("pack.mcmeta"),
            r#"{"pack":{"description":"Hide lower templates"},
                "filter":{"block":[{"path":"^structure/.*[.]nbt$"}]}}"#,
        )
        .unwrap();
        assert!(game.run_command("reload"));
        assert_eq!(marker(game), None);
        assert!(game.template_entry(builtin).is_none());
        let own = upper.join("data/generation_test/structure");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("probe.nbt"), template("own")).unwrap();
        assert!(game.run_command("reload"));
        assert_eq!(marker(game), Some(Tag::String("own".into())));
        assert!(game.run_command("datapack disable \"file/upper\""));
        assert_eq!(marker(game), Some(Tag::String("new".into())));
        assert!(game.template_entry(builtin).is_some());
        assert!(game.run_command("datapack enable \"file/upper\" before vanilla"));
        assert_eq!(marker(game), Some(Tag::String("new".into())));
        assert!(game.template_entry(builtin).is_some());
        assert!(
            !scratch
                .0
                .join("data/generation_test/structure/probe.nbt")
                .exists()
        );
    });
    assert!(ran, "the prepared-resource fixture must run this case");
}

#[test]
#[ignore = "daily"]
fn world_open_loads_functions_before_first_tick() {
    use crate::game::world_loading::WorldRequest;

    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!("world-open-datapacks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let pack = root.join("datapacks/test");
    for path in [
        "data/test/function",
        "data/minecraft/tags/function",
        "data/test/tags/item",
        "data/test/tags/worldgen/biome",
        "data/test/recipe",
    ] {
        std::fs::create_dir_all(pack.join(path)).unwrap();
    }
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"Function fixture"}}"#,
    )
    .unwrap();
    let function = pack.join("data/test/function/start.mcfunction");
    std::fs::write(
        &function,
        "scoreboard objectives add loaded dummy\nscoreboard players add times loaded 1\n",
    )
    .unwrap();
    std::fs::write(
        pack.join("data/minecraft/tags/function/load.json"),
        r#"{"values":["test:start"]}"#,
    )
    .unwrap();
    std::fs::write(
        pack.join("data/test/tags/item/sample.json"),
        r#"{"values":["minecraft:stone"]}"#,
    )
    .unwrap();
    std::fs::write(pack.join("data/test/recipe/sample.json"), r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond","count":1}}"#).unwrap();
    std::fs::write(
        pack.join("data/test/tags/worldgen/biome/feature_marker.json"),
        r#"{"values":[]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("datapacks.json"),
        r#"{"enabled":["file/test"],"disabled":[]}"#,
    )
    .unwrap();
    with_game(|game| {
        let mut request = WorldRequest::new(
            "test",
            Some("test"),
            Some(1),
            true,
            None,
            std::sync::Arc::new(horizon_client::gamerules::RuleRegistry::vanilla()),
        )
        .unwrap();
        request.save_root = root.clone();
        game.load_world(request).unwrap();
        assert!(game.fns.store.functions.contains_key("test:start"));
        assert_eq!(
            game.fns.store.tag_functions("minecraft:load"),
            ["test:start"]
        );
        assert!(game.items().item_tags["test:sample"].contains("minecraft:stone"));
        assert!(game.stations().recipe_index.contains("test:sample"));
        assert!(
            game.ui
                .registries
                .recipes
                .contains(&"test:sample".to_owned())
        );
        // Changes on disk must not make the first tick reload any table.
        std::fs::write(&function, "scoreboard objectives add changed dummy\n").unwrap();
        std::fs::write(
            pack.join("data/test/tags/item/sample.json"),
            r#"{"values":["minecraft:diamond"]}"#,
        )
        .unwrap();
        std::fs::remove_file(pack.join("data/test/recipe/sample.json")).unwrap();
        game.tick_functions();
        assert!(game.score.board.objective("loaded").is_some());
        assert!(game.score.board.objective("changed").is_none());
        game.tick_functions();
        assert_eq!(game.score.board.score("times", "loaded").unwrap().value, 1);
        assert!(game.items().item_tags["test:sample"].contains("minecraft:stone"));
        assert!(game.stations().recipe_index.contains("test:sample"));

        // Changing packs must not reload an old timer from disk.
        game.fns.schedule.schedule("test:start", 1000);
        game.save_schedule();
        game.fns.schedule.clear();
        assert!(game.run_command("datapack disable \"file/test\""));
        assert!(game.fns.schedule.is_empty());
        assert!(game.run_command("datapack enable \"file/test\""));
        assert!(game.fns.schedule.is_empty());

        // World-open selection and completions must both use the incoming
        // level's flags, even while `self.level` is still the old level.
        game.ui.registries.by_registry.clear();
        game.level.enabled_features = Default::default();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"Feature fixture"},"features":{"enabled":["test:feature"]}}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("data/test/recipe/reloaded.json"),
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:dirt"],"result":{"id":"minecraft:emerald","count":1}}"#,
        )
        .unwrap();
        let stack = game
            .reload_datapacks(false, &["test:feature".into()])
            .unwrap();
        assert!(
            game.ui.registries.by_registry["minecraft:worldgen/biome"]
                .tags
                .contains(&"test:feature_marker".to_owned())
        );
        assert!(
            !game
                .ui
                .registries
                .recipes
                .contains(&"test:sample".to_owned())
        );
        assert!(
            game.ui
                .registries
                .recipes
                .contains(&"test:reloaded".to_owned())
        );
        (game.world_tables, game.health_resources, _) = game
            .stage_world_tables(&stack, false, &game.options.resources.clone())
            .unwrap();
        assert!(game.items().item_tags["test:sample"].contains("minecraft:diamond"));
    });
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "daily"]
fn function_pack_rejects_invalid_ordinary_lines_before_execution() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    let dir =
        std::env::temp_dir().join(format!("horizon-function-admission-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/admission");
    let functions = pack.join("data/h144/function");
    let predicates = pack.join("data/h144/predicate");
    std::fs::create_dir_all(&functions).unwrap();
    std::fs::create_dir_all(&predicates).unwrap();
    std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Function admission","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
    std::fs::write(
        predicates.join("ready.json"),
        r#"{"type":"minecraft:all_of","terms":[]}"#,
    )
    .unwrap();
    for (name, text) in [
        (
            "good",
            "execute if predicate h144:ready run scoreboard players add good h144 1\n",
        ),
        (
            "bad",
            "scoreboard players set bad h144 1\nh144_unknown_command\nscoreboard players set bad h144 2\n",
        ),
        (
            "forbidden",
            "scoreboard players set forbidden h144 1\ntick freeze\nscoreboard players set forbidden h144 2\n",
        ),
        (
            "macro",
            "$h144_unknown_$(name)\nscoreboard players set macro h144 1\n",
        ),
        ("macro_bad", "$say $(name)\nh144_unknown_command\n"),
        (
            "sequence",
            "scoreboard players \\\nset sequence h144 17\nreturn 5\n",
        ),
        ("slash", "/say invalid\n"),
    ] {
        std::fs::write(functions.join(format!("{name}.mcfunction")), text).unwrap();
    }
    game.world_root = dir.clone();
    let run = |game: &mut Game<'_>, line: &str| {
        game.exec = ExecState::default();
        let source = game.player_source();
        game.execute_line(line, source)
    };
    run(&mut game, "scoreboard objectives add h144 dummy").unwrap();
    for name in ["good", "bad", "forbidden", "macro", "sequence"] {
        run(
            &mut game,
            &format!("scoreboard players set {name} h144 -99"),
        )
        .unwrap();
    }
    let clock = game.world.game_time;
    // This is the actual pack loader. Admission must not run any line.
    game.reload_datapacks(false, &game.level.enabled_features.clone())
        .unwrap();
    for name in ["good", "bad", "forbidden", "macro", "sequence"] {
        assert_eq!(game.score.board.score(name, "h144").unwrap().value, -99);
    }
    // Intended old failure: the invalid file previously ran both valid lines.
    assert!(run(&mut game, "function h144:bad").is_err());
    assert_eq!(game.score.board.score("bad", "h144").unwrap().value, -99);
    for name in ["bad", "forbidden", "macro_bad", "slash"] {
        assert!(
            !game
                .fns
                .store
                .functions
                .contains_key(&format!("h144:{name}"))
        );
        assert!(
            !game
                .ui
                .registries
                .functions
                .contains(&format!("h144:{name}"))
        );
        assert!(
            game.fns
                .store
                .errors
                .iter()
                .any(|(id, _)| id == &format!("h144:{name}"))
        );
    }
    assert!(run(&mut game, "function h144:forbidden").is_err());
    assert!(game.fns.store.functions.contains_key("h144:macro"));
    assert!(game.fns.store.functions["h144:macro"].is_macro());
    run(&mut game, "function h144:good").unwrap();
    assert_eq!(game.score.board.score("good", "h144").unwrap().value, -98);
    run(&mut game, "function h144:sequence").unwrap();
    assert_eq!(
        game.score.board.score("sequence", "h144").unwrap().value,
        17
    );
    assert_eq!(game.ui.registries.permission, 4);
    // A fresh same-pack predicate must be in the compilation snapshot on reload.
    std::fs::write(
        predicates.join("reloaded.json"),
        r#"{"type":"minecraft:all_of","terms":[]}"#,
    )
    .unwrap();
    std::fs::write(
        functions.join("good.mcfunction"),
        "execute if predicate h144:reloaded run scoreboard players add good h144 1\n",
    )
    .unwrap();
    game.reload_datapacks(true, &game.level.enabled_features.clone())
        .unwrap();
    assert!(game.fns.store.functions.contains_key("h144:good"));
    assert!(!game.fns.store.functions.contains_key("h144:forbidden"));
    assert!(
        !game
            .ui
            .registries
            .functions
            .contains(&"h144:forbidden".into())
    );
    assert_eq!(game.score.board.score("good", "h144").unwrap().value, -98);
    run(&mut game, "function h144:good").unwrap();
    assert_eq!(game.score.board.score("good", "h144").unwrap().value, -97);
    assert_eq!(
        game.score.board.score("forbidden", "h144").unwrap().value,
        -99
    );
    assert_eq!(game.world.game_time, clock);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `StringTemplate.fromString` fails a `$` line with no variable, so the
/// file is not registered, and `MacroFunction.MacroEntry.instantiate`
/// parses a substituted line, throwing `commands.function.error.parse`
/// before any of the call's lines run.
#[test]
#[ignore = "daily"]
fn macro_lines_need_a_variable_and_parse_after_substitution() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    let dir = std::env::temp_dir().join(format!("horizon-macro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let functions = dir.join("datapacks/macros/data/h166/function");
    std::fs::create_dir_all(&functions).unwrap();
    let format = horizon_core::version::DATA_PACK_FORMAT;
    std::fs::write(
        dir.join("datapacks/macros/pack.mcmeta"),
        serde_json::json!({"pack":{"description":"Macro lines","pack_format":format.0,"min_format":[format.0,format.1],"max_format":[format.0,format.1]}}).to_string(),
    )
    .unwrap();
    for (name, text) in [
        // No `$(…)`: not a macro at all, so the file does not load.
        ("novar", "$say hello\nscoreboard players add #ran h166 1\n"),
        // Substitutes to a line with a trailing argument; the plain lines
        // around it show that none of the call's lines ran.
        (
            "bad",
            "scoreboard players add #ran h166 1\n$scoreboard players set #seen h166 $(v) bogus\nscoreboard players add #ran h166 1\n",
        ),
        (
            "good",
            "$scoreboard players set #seen h166 $(v)\nscoreboard players add #ran h166 1\n",
        ),
    ] {
        std::fs::write(functions.join(format!("{name}.mcfunction")), text).unwrap();
    }
    game.world_root = dir.clone();
    let run = |game: &mut Game<'_>, line: &str| {
        game.exec = ExecState::default();
        let source = game.player_source();
        game.execute_line(line, source)
    };
    run(&mut game, "scoreboard objectives add h166 dummy").unwrap();
    run(&mut game, "scoreboard players set #ran h166 -99").unwrap();
    game.reload_datapacks(false, &game.level.enabled_features.clone())
        .unwrap();
    assert!(!game.fns.store.functions.contains_key("h166:novar"));
    assert!(
        game.fns
            .store
            .errors
            .iter()
            .any(|(id, e)| id == "h166:novar" && e.contains("No variables in macro"))
    );
    let error = run(&mut game, "function h166:novar").unwrap_err();
    assert_eq!(error.key, "arguments.function.unknown");
    let error = game.check_predicate("h166missing").unwrap_err();
    assert_eq!(error.key, "argument.resource_or_id.no_such_element");
    let text = error.message.plain();
    assert!(text.contains("minecraft:h166missing"), "{text}");
    assert!(text.contains("minecraft:predicate"), "{text}");
    // A substituted line that does not parse fails the call, so no line of
    // it runs, and the reason names the line `MacroEntry.instantiate` got.
    let error = run(&mut game, "function h166:bad {v:1}").unwrap_err();
    assert_eq!(error.key, "commands.function.instantiationFailure");
    let reason = error.message.plain();
    assert!(
        reason.contains("scoreboard players set #seen h166 1 bogus"),
        "{reason}"
    );
    assert_eq!(game.score.board.score("#ran", "h166").unwrap().value, -99);
    assert!(game.score.board.score("#seen", "h166").is_none());
    // A valid substitution still runs every line.
    run(&mut game, "function h166:good {v:7}").unwrap();
    assert_eq!(game.score.board.score("#ran", "h166").unwrap().value, -98);
    assert_eq!(game.score.board.score("#seen", "h166").unwrap().value, 7);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "daily"]
fn unless_function_keeps_a_fallthrough_after_running_it_once() {
    use horizon_client::datapack::FunctionLine;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.fns.loaded = true;
    let run = |game: &mut Game<'_>, line: &str| {
        game.exec = ExecState::default();
        let source = game.player_source();
        game.execute_line(line, source).unwrap();
    };
    run(&mut game, "scoreboard objectives add h154 dummy");
    let clock = game.world.game_time;
    for (name, tail) in [
        ("counter", None),
        ("zero", Some("return 0")),
        ("five", Some("return 5")),
        ("fail", Some("return fail")),
    ] {
        let id = format!("h154:{name}");
        let mut lines = vec![FunctionLine::Command(
            "scoreboard players add #calls h154 1".into(),
        )];
        if let Some(tail) = tail {
            lines.push(FunctionLine::Command(tail.into()));
        }
        game.fns.store.functions.insert(
            id.clone(),
            Arc::new(Function {
                id,
                lines,
                parameters: Vec::new(),
            }),
        );
    }
    // Explicit returns establish both signs before the old fallthrough
    // failure. The commands run through the actual function/execute route.
    for name in ["zero", "five", "fail", "counter"] {
        for sign in ["if", "unless"] {
            run(&mut game, "scoreboard players set #calls h154 0");
            run(&mut game, "scoreboard players set #out h154 99");
            run(
                &mut game,
                &format!(
                    "execute {sign} function h154:{name} run scoreboard players set #out h154 7"
                ),
            );
            assert_eq!(game.score.board.score("#calls", "h154").unwrap().value, 1);
            let keep = (name == "five") == (sign == "if");
            assert_eq!(
                game.score.board.score("#out", "h154").unwrap().value,
                if keep { 7 } else { 99 },
                "{sign} {name}"
            );
        }
    }
    assert_eq!(game.world.game_time, clock);
}

/// `MinecraftServer.configurePackRepository` starts from the world's level.dat
/// `DataPacks`, and `/datapack` (`reloadResources`' `setDataConfiguration`) puts its
/// change, the built-in pack's included, back into the level data the next save writes.
#[test]
#[ignore = "daily"]
fn the_pack_selection_is_level_dats() {
    use horizon_client::save::{Level, data_pack_selection};
    let root_dir = tempfile::tempdir().unwrap();
    let root = root_dir.path().to_owned();
    let format = horizon_core::version::DATA_PACK_FORMAT;
    for name in ["a", "b"] {
        let pack = root.join("datapacks").join(name);
        std::fs::create_dir_all(&pack).unwrap();
        let meta = serde_json::json!({"pack": {
            "description": "fixture",
            "min_format": [format.0, format.1], "max_format": [format.0, format.1]
        }});
        std::fs::write(pack.join("pack.mcmeta"), meta.to_string()).unwrap();
    }
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    // As vanilla leaves it after `/datapack disable "file/b"`.
    Level {
        data_packs: Some((ids(&["vanilla", "file/a"]), ids(&["file/b"]))),
        ..Level::default()
    }
    .write(&root)
    .unwrap();
    with_game(|game| {
        game.world_root = root.clone();
        game.level = Level::read(&root).unwrap();
        game.set_allow_commands(true);
        game.reload_datapacks(false, &[]).unwrap();
        assert_eq!(game.fns.enabled, ids(&["file/a"]), "file/b stays off");
        assert!(!game.cmds.vanilla_disabled);
        assert!(game.run_command("datapack disable \"file/a\""));
        assert!(game.run_command("datapack enable \"file/b\""));
        assert!(game.run_command("datapack disable vanilla"));
        // `getSelectedPacks(repo, true)`: every other available pack is disabled, the
        // feature packs the world leaves off among them.
        let selection = (
            ids(&["file/b"]),
            ids(&[
                "file/a",
                "minecart_improvements",
                "redstone_experiments",
                "trade_rebalance",
                "vanilla",
            ]),
        );
        assert_eq!(game.level.data_packs, Some(selection.clone()));
        game.level.write(&root).unwrap();
        assert_eq!(data_pack_selection(&root), Some(selection));
        // The next open: the built-in pack stays off.
        game.cmds.vanilla_disabled = false;
        game.level = Level::read(&root).unwrap();
        game.reload_datapacks(false, &[]).unwrap();
        assert!(game.cmds.vanilla_disabled);
        assert_eq!(game.fns.enabled, ids(&["file/b"]));
    });
}

/// Two packs override the same recipe: the later one in the selected
/// order wins, not the later one alphabetically.
#[test]
fn content_overlay_follows_enabled_order() {
    for order in [["file/a", "file/b"], ["file/b", "file/a"]] {
        let dir = std::env::temp_dir().join(format!(
            "horizon-overlay-{}-{}",
            std::process::id(),
            order[0].replace('/', "_")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for name in ["a", "b"] {
            let pack = dir.join("datapacks").join(name);
            std::fs::create_dir_all(pack.join("data/x/recipe")).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"fixture"}}"#,
            )
            .unwrap();
            std::fs::write(pack.join("data/x/recipe/r.json"), name).unwrap();
        }
        let json = serde_json::json!({"enabled": order, "disabled": []});
        std::fs::write(dir.join("datapacks.json"), json.to_string()).unwrap();
        let stack = pack_stack(
            &dir,
            std::path::Path::new(""),
            &Default::default(),
            &Default::default(),
            true,
            &[],
            &[],
        );
        let files = content_overlay(&stack);
        let (_, versions) = files.iter().find(|(id, _)| id == "recipe/x:r").unwrap();
        let last = versions.last().unwrap();
        assert_eq!(
            last.as_slice(),
            order[1].trim_start_matches("file/").as_bytes()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// What a native mod contributes (`native_data_pack_files`) joins the load
/// the tables are built from, a world's first open and `/reload` alike
/// (`Game::stage_world_tables` is both), and sits below the world's own
/// packs. Each load asks again, so it is the current contribution that
/// counts.
#[test]
fn contributed_files_join_the_load_below_the_worlds_packs() {
    let dir = std::env::temp_dir().join(format!("horizon-contributed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks").join("pack");
    std::fs::create_dir_all(pack.join("data/pkg/tags/item")).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        pack.join("data/pkg/tags/item/both.json"),
        r#"{"replace": true, "values": ["pkg:from_pack"]}"#,
    )
    .unwrap();
    let settings = serde_json::json!({"enabled": ["file/pack"], "disabled": []});
    std::fs::write(dir.join("datapacks.json"), settings.to_string()).unwrap();
    let tag = |entry: &str| format!(r#"{{"values": ["{entry}"]}}"#).into_bytes();
    std::fs::create_dir_all(pack.join("data/pkg/recipe")).unwrap();
    std::fs::write(
        pack.join("data/pkg/recipe/shared.json"),
        br#"{"result":"world"}"#,
    )
    .unwrap();
    let passive = horizon_assets::resource_source::ResourceSource::indexed(
        ["shared", "native_only"]
            .map(|name| {
                (
                    format!("data/pkg/recipe/{name}.json"),
                    horizon_assets::resource_source::Resource::bytes(
                        br#"{"result":"passive"}"#.to_vec(),
                    ),
                )
            })
            .into_iter()
            .collect(),
    );
    let stack = pack_stack(
        &dir,
        std::path::Path::new(""),
        &Default::default(),
        &passive,
        true,
        &[],
        &[],
    );
    let files = overlay_files(
        &stack,
        vec![
            ("tags/pkg:item/both".to_owned(), tag("pkg:from_mod")),
            ("tags/pkg:item/mod_only".to_owned(), tag("pkg:only_mod")),
            (
                "recipe/pkg:shared".into(),
                br#"{"result":"native"}"#.to_vec(),
            ),
            (
                "recipe/pkg:native_only".into(),
                br#"{"result":"native"}"#.to_vec(),
            ),
        ],
    );
    let recipe_result = |id: &str| {
        let (_, versions) = files.iter().find(|(key, _)| key == id).unwrap();
        serde_json::from_slice::<serde_json::Value>(versions.last().unwrap()).unwrap()["result"]
            .clone()
    };
    assert_eq!(recipe_result("recipe/pkg:shared"), "world");
    assert_eq!(recipe_result("recipe/pkg:native_only"), "native");
    // The pack's file is the path's last (`PackOverlay::top`), and its
    // `replace` drops what the mod put below it.
    let (_, versions) = files
        .iter()
        .find(|(id, _)| id == "tags/pkg:item/both")
        .unwrap();
    assert!(horizon_world::loot::PackOverlay::top(versions).starts_with(b"{\"replace\""));
    let overlay = horizon_world::loot::PackOverlay::new(&files);
    let tags = horizon_items::items::load_tags(&dir, "item", &overlay).unwrap();
    assert!(tags["pkg:both"].contains("pkg:from_pack"));
    assert!(!tags["pkg:both"].contains("pkg:from_mod"));
    // A path only the mod has reaches the tables too.
    assert_eq!(
        tags["pkg:mod_only"].iter().collect::<Vec<_>>(),
        ["pkg:only_mod"]
    );
    // The next load asks again: the new contribution, not the first's.
    let files = overlay_files(
        &stack,
        vec![("tags/pkg:item/mod_only".to_owned(), tag("pkg:second_load"))],
    );
    let overlay = horizon_world::loot::PackOverlay::new(&files);
    let tags = horizon_items::items::load_tags(&dir, "item", &overlay).unwrap();
    assert_eq!(
        tags["pkg:mod_only"].iter().collect::<Vec<_>>(),
        ["pkg:second_load"]
    );
    // A file that isn't JSON is skipped alone, not the whole load.
    let files = overlay_files(
        &stack,
        vec![
            ("tags/pkg:item/mod_only".to_owned(), b"{not json".to_vec()),
            ("tags/pkg:item/good".to_owned(), tag("pkg:good")),
        ],
    );
    let overlay = horizon_world::loot::PackOverlay::new(&files);
    let tags = horizon_items::items::load_tags(&dir, "item", &overlay).unwrap();
    assert!(!tags.contains_key("pkg:mod_only"));
    assert!(tags["pkg:good"].contains("pkg:good"));
    // With nothing contributed the overlay is the packs' own.
    assert_eq!(overlay_files(&stack, Vec::new()), content_overlay(&stack));
    let _ = std::fs::remove_dir_all(&dir);
}
