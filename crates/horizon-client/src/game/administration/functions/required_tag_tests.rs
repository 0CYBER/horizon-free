use super::*;

#[test]
#[ignore = "daily"]
fn real_pack_required_tag_failures_execute_no_partial_functions() {
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    let dir = std::env::temp_dir().join(format!(
        "horizon-required-tags-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let pack = dir.join("datapacks/h145");
    let write = |path: &str, body: &str| {
        let path = pack.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    let (major, minor) = horizon_core::version::DATA_PACK_FORMAT;
    write(
        "pack.mcmeta",
        &serde_json::json!({"pack": {
            "description": "Required dependency test", "pack_format": major,
            "min_format": [major, minor], "max_format": [major, minor],
        }})
        .to_string(),
    );
    for (i, name) in ["a", "b", "c"].iter().enumerate() {
        write(
            &format!("data/h145/function/{name}.mcfunction"),
            &format!(
                "scoreboard players add {name} h145 1\nscoreboard players operation order h145 *= ten h145\nscoreboard players add order h145 {}\n",
                i + 1,
            ),
        );
    }
    let tags = serde_json::json!({
        "empty": [], "ordered": ["h145:a", "h145:b", "h145:a"],
        "nested": ["#h145:empty", "#h145:ordered", "h145:a"],
        "optional_member": ["h145:a", {"id":"h145:missing","required":false}, "h145:b"],
        "optional_child": ["h145:a", {"id":"#h145:missing","required":false}, "h145:b"],
        "missing_first": ["h145:missing", "h145:a"],
        "missing_last": ["h145:a", "h145:missing"],
        "missing_child": ["h145:a", "#h145:missing"],
        "invalid_child": ["h145:c", "h145:missing"],
        "required_invalid_child": ["h145:a", "#h145:invalid_child", "h145:b"],
        "optional_invalid_child": ["h145:a", {"id":"#h145:invalid_child","required":false}, "h145:b"],
    });
    for (name, values) in tags.as_object().unwrap() {
        write(
            &format!("data/h145/tags/function/{name}.json"),
            &serde_json::json!({"values": values}).to_string(),
        );
    }
    game.world_root = dir.clone();
    game.build_registries();
    game.set_allow_commands(true);
    let run = |game: &mut Game<'_>, line: &str| {
        game.exec = ExecState::default();
        let source = game.player_source();
        if let Err(error) = game.execute_line(line, source) {
            assert!(line.contains("function #h145:"), "{line}: {error:?}");
            // `FunctionArgument.getFunctionTag`: a tag that failed to load is unknown.
            let key = if line.contains("#h145:empty") {
                "commands.function.scheduled.no_functions"
            } else {
                "arguments.function.tag.unknown"
            };
            assert_eq!(error.key, key, "{line}");
        }
    };
    run(&mut game, "scoreboard objectives add h145 dummy");
    run(&mut game, "scoreboard players set ten h145 10");
    run(&mut game, "scoreboard players set sentinel h145 73");
    let clock = game.world.game_time;
    run(&mut game, "reload");
    assert_eq!(
        game.score.board.score("sentinel", "h145").unwrap().value,
        73
    );
    assert!(game.fns.enabled.contains(&"file/h145".to_owned()));
    assert!(
        game.fns.store.errors.is_empty(),
        "{:?}",
        game.fns.store.errors
    );
    for name in ["a", "b", "c"] {
        assert!(
            game.fns
                .store
                .functions
                .contains_key(&format!("h145:{name}"))
        );
    }
    for name in tags.as_object().unwrap().keys() {
        assert!(
            game.fns
                .store
                .function_tags
                .contains_key(&format!("h145:{name}"))
        );
    }
    let score = |game: &Game<'_>, key: &str| game.score.board.score(key, "h145").unwrap().value;
    let reset = |game: &mut Game<'_>| {
        for key in ["a", "b", "c", "order"] {
            run(game, &format!("scoreboard players set {key} h145 0"));
            assert_eq!(score(game, key), 0);
        }
    };
    // Independent actual functions and valid tag controls run before the defect assertions.
    for (target, expected) in [
        ("h145:a", [1, 0, 0, 1]),
        ("h145:b", [0, 1, 0, 2]),
        ("h145:c", [0, 0, 1, 3]),
        ("#h145:empty", [0, 0, 0, 0]),
        ("#h145:ordered", [1, 1, 0, 12]),
        ("#h145:nested", [1, 1, 0, 12]),
        ("#h145:optional_member", [1, 1, 0, 12]),
        ("#h145:optional_child", [1, 1, 0, 12]),
    ] {
        reset(&mut game);
        run(&mut game, &format!("function {target}"));
        assert_eq!(
            [
                score(&game, "a"),
                score(&game, "b"),
                score(&game, "c"),
                score(&game, "order")
            ],
            expected,
            "{target}"
        );
    }
    println!(
        "H145 actual pack metadata, functions, empty/nested/dedup, optional-missing and reload controls admitted"
    );
    let mut failures = Vec::new();
    for name in [
        "missing_first",
        "missing_last",
        "missing_child",
        "invalid_child",
        "required_invalid_child",
        "optional_invalid_child",
    ] {
        reset(&mut game);
        run(&mut game, "scoreboard players set result h145 31");
        run(&mut game, "scoreboard players set success h145 17");
        assert_eq!((score(&game, "result"), score(&game, "success")), (31, 17));
        run(
            &mut game,
            &format!(
                "execute store result score result h145 store success score success h145 run function #h145:{name}"
            ),
        );
        let actual = [
            score(&game, "a"),
            score(&game, "b"),
            score(&game, "c"),
            score(&game, "order"),
        ];
        let expected = if name == "optional_invalid_child" {
            [1, 1, 0, 12]
        } else {
            [0, 0, 0, 0]
        };
        if actual != expected {
            failures.push(format!("{name}: {actual:?} expected {expected:?}"));
        }
        let ids = game.fns.store.tag_functions(&format!("h145:{name}"));
        let expected_ids: Vec<String> = if name == "optional_invalid_child" {
            vec!["h145:a".into(), "h145:b".into()]
        } else {
            Vec::new()
        };
        if ids != expected_ids {
            failures.push(format!(
                "{name}: DataStore {ids:?} expected {expected_ids:?}"
            ));
        }
    }
    assert_eq!(game.world.game_time, clock);
    drop(game);
    std::fs::remove_dir_all(dir).unwrap();
    assert!(
        failures.is_empty(),
        "required tag partial execution: {failures:#?}"
    );
}

#[test]
#[ignore = "daily"]
fn named_predicates_resolve_loaded_references_for_actual_sources() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        let dir = std::env::temp_dir().join(format!(
            "horizon-predicate-reference-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/references");
        let folder = pack.join("data/h121/predicate");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Predicate references","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let write = |name: &str, value: serde_json::Value| {
            std::fs::write(folder.join(format!("{name}.json")), value.to_string()).unwrap();
        };
        write(
            "pig",
            serde_json::json!({"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:pig"}}),
        );
        write(
            "cow",
            serde_json::json!({"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:cow"}}),
        );
        write(
            "reference",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig"]}),
        );
        write(
            "inverted",
            serde_json::json!({"type":"minecraft:inverted","term":"h121:pig"}),
        );
        write(
            "conjunction",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig",{"type":"minecraft:inverted","term":"h121:cow"}]}),
        );
        write(
            "both",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig","h121:cow"]}),
        );
        write(
            "either",
            serde_json::json!({"type":"minecraft:any_of","terms":["h121:pig","h121:cow"]}),
        );
        write(
            "repeated",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:pig","h121:pig"]}),
        );
        for index in 0..33 {
            let next = if index == 32 {
                "h121:pig".to_owned()
            } else {
                format!("h121:chain_{}", index + 1)
            };
            write(
                &format!("chain_{index}"),
                serde_json::json!({"type":"minecraft:all_of","terms":[next]}),
            );
        }
        game.world_root = dir.clone();
        game.reload_datapacks(false, &[]).unwrap();
        assert!(game.fns.store.predicates.contains_key("h121:reference"));
        assert!(
            game.ui
                .registries
                .predicates
                .contains(&"h121:reference".into())
        );
        let run = |game: &mut Game<'_>, line: &str| {
            game.exec = ExecState::default();
            let source = game.player_source();
            game.execute_line(line, source).unwrap();
        };
        run(game, "scoreboard objectives add h121 dummy");
        let mut actors = Vec::new();
        for (index, kind) in ["pig", "cow"].into_iter().enumerate() {
            let uuid = [121, 20, 30, index as i32 + 1];
            let tag = Tag::compound([
                (
                    "id",
                    Tag::String(format!("minecraft:{kind}").as_str().into()),
                ),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double((4.5 + index as f64 * 4.0).to_bits()),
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
            assert_eq!(
                game.entity_view_of(Target::Mob(id)).kind,
                format!("minecraft:{kind}")
            );
            actors.push((id, save::uuid_text(uuid), kind));
        }
        let clock = game.world.game_time;
        for (_, uuid, kind) in &actors {
            let pig = *kind == "pig";
            for (name, expected) in [
                ("pig", pig),
                ("cow", !pig),
                ("reference", pig),
                ("inverted", !pig),
                ("conjunction", pig),
                ("both", false),
                ("either", true),
                ("repeated", pig),
                ("chain_0", pig),
            ] {
                for sign in ["if", "unless"] {
                    run(game, "scoreboard players set branch h121 -99");
                    run(
                        game,
                        &format!(
                            "execute as {uuid} {sign} predicate h121:{name} run scoreboard players set branch h121 1"
                        ),
                    );
                    // The intended old failure is the real loaded reference on the pig.
                    assert_eq!(
                        game.score.board.score("branch", "h121").unwrap().value,
                        if expected == (sign == "if") { 1 } else { -99 },
                        "{kind} {sign} {name}"
                    );
                }
            }
        }
        let previous = game.command_source;
        let server = game.server_source();
        assert!(server.entity.is_none());
        game.command_source = Some(server);
        assert!(!game.check_predicate("h121:pig").unwrap());
        assert!(!game.check_predicate("h121:reference").unwrap());
        assert!(game.check_predicate("h121:inverted").unwrap());
        assert!(game.check_predicate("h121:absent").is_err());
        game.command_source = previous;
        // Defensive evaluator controls only. Java rejects these graphs at
        // world load, so this does not establish startup/availability parity.
        write(
            "missing",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:absent"]}),
        );
        write(
            "nested_missing",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:missing"]}),
        );
        write(
            "not_missing",
            serde_json::json!({"type":"minecraft:inverted","term":"h121:absent"}),
        );
        write(
            "cycle_a",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:cycle_b"]}),
        );
        write(
            "cycle_b",
            serde_json::json!({"type":"minecraft:all_of","terms":["h121:cycle_a"]}),
        );
        write(
            "not_cycle",
            serde_json::json!({"type":"minecraft:inverted","term":"h121:cycle_a"}),
        );
        for invalid in ["h121:absent", "h121:cycle_a"] {
            for (label, kind, first) in [
                ("any_skip", "minecraft:any_of", "h121:pig"),
                ("any_reach", "minecraft:any_of", "h121:cow"),
                ("all_skip", "minecraft:all_of", "h121:cow"),
                ("all_reach", "minecraft:all_of", "h121:pig"),
            ] {
                write(
                    &format!("{label}_{}", invalid.split(':').next_back().unwrap()),
                    serde_json::json!({"type":kind,"terms":[first,invalid]}),
                );
            }
        }
        let canonical = pack.join("data/minecraft/predicate/h121_canonical.json");
        std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
        std::fs::write(
            canonical,
            r#"{"type":"minecraft:all_of","terms":["h121_canonical"]}"#,
        )
        .unwrap();
        // Invalid holders now refuse the candidate at reload, keeping the working library.
        assert!(game.reload_datapacks(false, &[]).is_err());
        let mut source = game.player_source();
        source.entity = Some(Target::Mob(actors[0].0));
        source.pos = game.target_position(Target::Mob(actors[0].0)).unwrap();
        game.command_source = Some(source);
        for name in [
            "missing",
            "nested_missing",
            "not_missing",
            "cycle_a",
            "not_cycle",
            "any_skip_absent",
            "any_reach_absent",
            "all_skip_absent",
            "all_reach_absent",
            "any_skip_cycle_a",
            "any_reach_cycle_a",
            "all_skip_cycle_a",
            "all_reach_cycle_a",
        ] {
            assert!(
                !game
                    .fns
                    .store
                    .predicates
                    .contains_key(&format!("h121:{name}"))
            );
            assert!(
                game.check_predicate(&format!("h121:{name}")).is_err(),
                "{name}"
            );
        }
        assert!(game.check_predicate("minecraft:h121_canonical").is_err());
        assert!(game.check_predicate("h121:reference").unwrap());
        game.command_source = previous;
        assert_eq!(game.world.game_time, clock);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
fn the_tick_tag_is_resolved_once_per_loaded_store() {
    let function = |id: &str| Function {
        id: id.into(),
        lines: Vec::new(),
        parameters: Vec::new(),
    };
    let store_with = |ids: &[&str]| {
        let mut store = DataStore::default();
        for id in ids {
            store.functions.insert((*id).into(), Arc::new(function(id)));
        }
        store.function_tags.insert(
            "minecraft:tick".into(),
            ids.iter()
                .map(|id| ((*id).to_owned(), true, false))
                .collect(),
        );
        store
    };
    let mut fns = FnState::default();
    fns.replace_store(store_with(&["t:a"]));
    assert_eq!(&*fns.ticking(), ["t:a"]);
    // Later ticks read the list resolved at the load, not the store's tag again...
    fns.store.function_tags.clear();
    for _ in 0..3 {
        assert_eq!(&*fns.ticking(), ["t:a"]);
    }
    // ...until a reload replaces the store.
    fns.replace_store(store_with(&["t:b", "t:c"]));
    assert_eq!(&*fns.ticking(), ["t:b", "t:c"]);
}

#[test]
fn region_store_handoff_uses_revision_and_shares_data_files() {
    let store_with = |command: &str, file: &[u8]| {
        let mut store = DataStore::default();
        store.functions.insert(
            "test:fn".into(),
            Arc::new(Function {
                id: "test:fn".into(),
                lines: vec![datapack::FunctionLine::Command(command.into())],
                parameters: Vec::new(),
            }),
        );
        store
            .files
            .insert("tags/test:item/changed".into(), vec![file.to_vec()]);
        store
    };

    let mut server = FnState::default();
    server.replace_store(store_with("say old", b"old"));
    let mut region = FnState::default();
    assert!(region.share_from(&server));
    let files = Arc::clone(&region.files);
    assert!(Arc::ptr_eq(&files, &server.files));
    assert_eq!(
        region.store.functions["test:fn"].lines[0],
        datapack::FunctionLine::Command("say old".into())
    );

    region
        .predicate_tags
        .lock()
        .unwrap()
        .entry("item".into())
        .or_default()
        .insert("changed".into(), ["test:old".into()].into_iter().collect());
    assert!(!region.share_from(&server));
    assert!(Arc::ptr_eq(&files, &region.files));
    assert!(!region.predicate_tags.lock().unwrap().is_empty());

    server.replace_store(store_with("say new", b"new"));
    assert!(region.share_from(&server));
    assert_eq!(
        region.store.functions["test:fn"].lines[0],
        datapack::FunctionLine::Command("say new".into())
    );
    assert!(Arc::ptr_eq(&region.files, &server.files));
    assert_eq!(
        region.files["tags/test:item/changed"],
        vec![b"new".to_vec()]
    );
    assert!(region.predicate_tags.lock().unwrap().is_empty());
}

#[test]
fn timer_queue_orders_dedups_removes_and_handles_reentrant_bursts() {
    let mut q = TimerQueue::default();
    assert!(!q.has_due(0));
    assert_eq!(q.pop_due(0), None);

    // Out-of-order trigger times and same-tick FIFO tie-breaking.
    assert!(q.schedule("ns:later", 20));
    assert!(q.schedule("ns:first", 10));
    assert!(q.schedule("ns:second", 10));
    assert!(q.schedule("ns:overdue", 5));
    // Duplicate (id, time) is ignored without changing its sequence position.
    assert!(!q.schedule("ns:first", 10));
    // Append: same id at a different time is kept alongside the earlier one.
    assert!(q.schedule("ns:first", 15));
    assert_eq!(q.len(), 5);

    // Before the earliest due tick, nothing pops.
    assert!(!q.has_due(4));
    assert_eq!(q.pop_due(4), None);

    // Due burst at tick 10 drains (5, overdue), then (10, first), then (10, second).
    // Simulate re-entrant `/schedule clear` + self-reschedule mid-burst.
    assert!(q.has_due(10));
    assert_eq!(q.pop_due(10).as_deref(), Some("ns:overdue"));
    assert_eq!(q.pop_due(10).as_deref(), Some("ns:first"));
    // Re-entrantly cancel `ns:second` (also due at 10) and reschedule `ns:first` at 10.
    assert_eq!(q.remove("ns:second"), 1);
    assert_eq!(q.remove("ns:missing"), 0);
    // `ns:first` still has its tick-15 entry, and tick-10 was popped so it can be scheduled again.
    assert!(q.schedule("ns:first", 10));
    assert_eq!(q.pop_due(10).as_deref(), Some("ns:first"));
    assert_eq!(q.pop_due(10), None);

    // Remaining entries iterate in `(time, seq)` order and clear by id removes all of them.
    assert!(q.schedule("ns:first", 25));
    let remaining: Vec<_> = q
        .iter()
        .map(|(id, time, _)| (id.to_owned(), time))
        .collect();
    assert_eq!(
        remaining,
        vec![
            ("ns:first".to_owned(), 15),
            ("ns:later".to_owned(), 20),
            ("ns:first".to_owned(), 25),
        ]
    );
    assert_eq!(q.remove("ns:first"), 2);
    assert_eq!(q.len(), 1);
    assert_eq!(q.event_ids().collect::<Vec<_>>(), vec!["ns:later"]);
    assert_eq!(q.pop_due(20).as_deref(), Some("ns:later"));
    assert!(q.is_empty());
    assert!(q.event_ids().next().is_none());
}
