use super::*;

fn scene<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    name: &str,
) -> (Game<'a>, std::path::PathBuf) {
    let (mut game, high) = packs(resources, name);
    game.ensure_datapacks();
    assert!(game.run_command("setblock 0 100 0 chest{Items:[{Slot:0b,id:\"stone\",count:5},{Slot:1b,id:\"dirt\",count:2},{Slot:3b,id:\"stone\",count:7}]}"));
    assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
    (game, high)
}

/// A world with two packs that both define `parity:first_three`; nothing loaded yet.
fn packs<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    name: &str,
) -> (Game<'a>, std::path::PathBuf) {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    let root = std::env::current_dir().unwrap().join(name);
    assert!(!root.exists());
    let mut high = std::path::PathBuf::new();
    for (pack, limit) in [("a-low", 1), ("parity", 3)] {
        let dir = root.join("datapacks").join(pack);
        std::fs::create_dir_all(dir.join("data/parity/slot_source")).unwrap();
        std::fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":"slot snapshot","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let path = dir.join("data/parity/slot_source/first_three.json");
        std::fs::write(&path, serde_json::json!({"type":"minecraft:limit_slots","limit":limit,"slot_source":{"type":"minecraft:slot_range","slots":"container.*"}}).to_string()).unwrap();
        high = path;
    }
    game.world_root = root;
    (game, high)
}

#[test]
#[ignore = "daily"]
fn a_broken_slot_source_refuses_the_first_load_until_it_is_fixed() {
    let mut resources = None;
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("slot-source-first-load-world");
    let (mut game, file) = packs(&mut resources, world.to_str().unwrap());
    let features = game.level.enabled_features.clone();
    let fixed = std::fs::read_to_string(&file).unwrap();
    // Broken before any command runs, since a command loads the packs lazily.
    std::fs::write(&file, "{").unwrap();
    assert!(game.run_command("setblock 0 100 0 chest{Items:[{Slot:0b,id:\"stone\",count:5},{Slot:1b,id:\"dirt\",count:2},{Slot:3b,id:\"stone\",count:7}]}"));
    assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
    // The last one parses and binds; only its codec refuses the slot range.
    for definition in [
        "{",
        r#""parity:first_three""#,
        r#"{"type":"minecraft:slot_range","slots":"container.nope"}"#,
    ] {
        std::fs::write(&file, definition).unwrap();
        // MinecraftServer: the world does not open on a failed first load.
        assert!(
            game.open_world_datapacks(&features).is_err(),
            "{definition}"
        );
        // The lazy path admits nothing either.
        game.ensure_datapacks();
        assert!(!game.run_command("execute if slots block 0 100 0 parity:first_three"));
    }
    // Nothing marked the packs loaded, so the next lazy load picks up the fix.
    std::fs::write(&file, fixed).unwrap();
    game.ensure_datapacks();
    count(&mut game, 3);
}

fn count(game: &mut Game<'_>, expected: i32) {
    assert!(game.run_command("execute store result score #r slotprobe run execute if slots block 0 100 0 parity:first_three"));
    assert_eq!(
        game.score.board.score("#r", "slotprobe").unwrap().value,
        expected
    );
}

/// A world's first open admits the packs before its tables exist, so a filter and a
/// function naming a tag their pack adds must not be dropped after the check passed.
#[test]
#[ignore = "daily"]
fn a_first_open_admits_a_filter_naming_an_item_tag_its_pack_adds() {
    let mut resources = None;
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("slot-source-first-open-tag-world");
    let (mut game, file) = packs(&mut resources, world.to_str().unwrap());
    let data = file.parent().unwrap().parent().unwrap().to_path_buf();
    std::fs::create_dir_all(data.join("tags/item")).unwrap();
    std::fs::write(
        data.join("tags/item/allowed.json"),
        r#"{"values":["minecraft:stone"]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(data.join("function")).unwrap();
    std::fs::write(
        data.join("function/probe.mcfunction"),
        "execute if items block 0 100 0 container.0 #parity:allowed\n",
    )
    .unwrap();
    std::fs::write(&file, r##"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.*"},"item_filter":{"items":"#parity:allowed"}}"##).unwrap();
    let features = game.level.enabled_features.clone();
    let stack = game.open_world_datapacks(&features).unwrap();
    let root = game.options.resources.clone();
    game.open_world_tables(&stack, &root).unwrap();
    assert!(game.run_command("setblock 0 100 0 chest{Items:[{Slot:0b,id:\"stone\",count:5},{Slot:1b,id:\"dirt\",count:2},{Slot:3b,id:\"stone\",count:7}]}"));
    assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
    count(&mut game, 2); // The two stone stacks: the source was admitted.
    assert!(game.run_command("function parity:probe")); // So was the function.
}

/// The candidate's own item tags count: the world tables that publish them are staged
/// after the slot sources are checked.
#[test]
#[ignore = "daily"]
fn a_filtered_source_may_name_an_item_tag_its_pack_adds() {
    let mut resources = None;
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("slot-source-pack-tag-world");
    let (mut game, file) = scene(&mut resources, world.to_str().unwrap());
    let features = game.level.enabled_features.clone();
    count(&mut game, 3);
    let tag = file
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("tags/item/allowed.json");
    std::fs::create_dir_all(tag.parent().unwrap()).unwrap();
    std::fs::write(&tag, r#"{"values":["minecraft:stone"]}"#).unwrap();
    std::fs::write(&file, r##"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.*"},"item_filter":{"items":"#parity:allowed"}}"##).unwrap();
    assert!(game.reload_datapacks(true, &features).is_ok());
    count(&mut game, 2); // The two stone stacks.
    // Without the tag the same source names a tag no pack defines any more.
    std::fs::remove_file(&tag).unwrap();
    assert!(game.reload_datapacks(true, &features).is_err());
    count(&mut game, 2); // The rejected candidate keeps the loaded snapshot.
}

#[test]
#[ignore = "daily"]
fn loaded_snapshot_changes_only_on_existing_reload_with_pack_precedence() {
    let mut resources = None;
    let directory = tempfile::tempdir().unwrap();
    let world = directory.path().join("slot-source-snapshot-world");
    let (mut game, file) = scene(&mut resources, world.to_str().unwrap());
    let before = game.block_entity_nbt([0, 100, 0]).unwrap();
    let clock = game.world.game_time;
    count(&mut game, 3); // Higher-priority pack overrides the same id.
    std::fs::write(&file, r#"{"type":"minecraft:limit_slots","limit":2,"slot_source":{"type":"minecraft:slot_range","slots":"container.*"}}"#).unwrap();
    count(&mut game, 3); // Disk edits do not change the loaded snapshot.
    game.reload_datapacks(true, &game.level.enabled_features.clone())
        .unwrap();
    count(&mut game, 2);
    let features = game.level.enabled_features.clone();
    std::fs::write(&file, "{").unwrap();
    assert!(game.reload_datapacks(true, &features).is_err());
    count(&mut game, 2); // Rejected candidate retains the accepted snapshot.
    // The registry reads a file with TYPED_CODEC: neither a holder id nor an
    // inline list of sources loads, nor a source the codec refuses.
    for definition in [
        r#""parity:first_three""#,
        r#"[{"type":"minecraft:slot_range","source":"container","slots":"container.0"}]"#,
        // Parses and binds; only its codec refuses the slot range.
        r#"{"type":"minecraft:slot_range","slots":"container.nope"}"#,
        // FilteredSlotSource's item_filter is an ItemPredicate: its items must exist.
        r#"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.0"},"item_filter":{"items":"minecraft:does_not_exist"}}"#,
    ] {
        std::fs::write(&file, definition).unwrap();
        assert!(
            game.reload_datapacks(true, &features).is_err(),
            "{definition}"
        );
        count(&mut game, 2);
    }
    // The same filtered source with an item that exists loads.
    std::fs::write(&file, r#"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.0"},"item_filter":{"items":"minecraft:stone"}}"#).unwrap();
    assert!(game.reload_datapacks(true, &features).is_ok());
    count(&mut game, 1); // container.0 holds stone.
    assert!(!game.run_command("execute if slots block 0 100 0 first_three"));
    assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
    assert_eq!(game.world.game_time, clock);
}

#[test]
#[ignore = "daily"]
fn admitted_absent_executor_sources_fail_without_player_fallback() {
    let mut resources = None;
    let (mut game, _) = scene(&mut resources, "slot-source-unsupported-world");
    let path = game
        .world_root
        .join("datapacks/parity/data/parity/slot_source/this.json");
    std::fs::write(
        path,
        r#"{"type":"minecraft:slot_range","source":"this","slots":"weapon.mainhand"}"#,
    )
    .unwrap();
    game.reload_datapacks(true, &[]).unwrap();
    let before = game.block_entity_nbt([0, 100, 0]).unwrap();
    let clock = game.world.game_time;
    count(&mut game, 3);
    let player_was_present = game.player.is_some();
    println!("absent executor: actual Player present={player_was_present}");
    let mut commands = vec![
        "item modify block 0 100 0 parity:this {type:\"minecraft:set_count\",count:1}".to_owned(),
    ];
    for mode in ["replace", "fill", "override"] {
        commands.push(format!(
            "item {mode} block 0 100 0 parity:this with diamond"
        ));
        // `override` takes no source as empty stacks: below.
        if mode != "override" {
            commands.push(format!(
                "item {mode} block 0 100 0 container.0 from block 0 100 0 parity:this"
            ));
        }
    }
    for command in commands {
        let dispatcher = horizon_client::command::vanilla::game_dispatcher();
        assert!(
            dispatcher
                .parse(&command, &game.ui.registries)
                .executable()
                .is_ok(),
            "registered argument must be admitted: {command}"
        );
        assert!(
            !game.run_command(&command),
            "absent executor must not fall back to a Player: {command}"
        );
        assert_eq!(
            game.block_entity_nbt([0, 100, 0]).as_ref(),
            Some(&before),
            "{command}"
        );
        assert_eq!(game.player.is_some(), player_was_present);
        assert_eq!(game.world.game_time, clock);
    }
    // `ItemCommands.getItems` (26.4) lets `override` go on without a source stack, and
    // `overrideItemProvider` then hands out empty ones: the slot is cleared.
    assert!(game.run_command("execute if items block 0 100 0 container.0 *"));
    assert!(
        game.run_command("item override block 0 100 0 container.0 from block 0 100 0 parity:this")
    );
    assert!(!game.run_command("execute if items block 0 100 0 container.0 *"));
}

/// SlotSources.CODEC is a holder codec: a quoted id is the same reference
/// as an unquoted one, and so is a group's single quoted term.
/// LimitSlotSource's limit is ExtraCodecs.POSITIVE_INT: a string or 0
/// fails to parse, and the command changes nothing.
#[test]
#[ignore = "daily"]
fn quoted_holders_resolve_and_a_non_int_limit_fails_to_parse() {
    let mut resources = None;
    let (mut game, _) = scene(&mut resources, "slot-source-quoted-world");
    let before = game.block_entity_nbt([0, 100, 0]).unwrap();
    let clock = game.world.game_time;
    count(&mut game, 3);
    for source in [
        r#""parity:first_three""#,
        r#"{type:"group",terms:"parity:first_three"}"#,
    ] {
        assert!(game.run_command("scoreboard players set #q slotprobe -99"));
        assert!(game.run_command(&format!(
            "execute store result score #q slotprobe run execute if slots block 0 100 0 {source}"
        )));
        assert_eq!(
            game.score.board.score("#q", "slotprobe").unwrap().value,
            3,
            "{source}"
        );
    }
    for limit in [r#""x""#, "0"] {
        assert!(game.run_command("scoreboard players set #q slotprobe -99"));
        let command = format!(
            "execute store result score #q slotprobe run execute if slots block 0 100 0 {{type:\"limit_slots\",limit:{limit},slot_source:{{type:\"slot_range\",slots:\"container.*\"}}}}"
        );
        assert!(!game.run_command(&command), "{command}");
        assert_eq!(
            game.score.board.score("#q", "slotprobe").unwrap().value,
            -99,
            "{command}"
        );
    }
    assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
    assert_eq!(game.world.game_time, clock);
}

/// `SlotCollection.Limited` makes a `LimitingSelector` per target, and one inside
/// a filter counts the slots the filter then turns down.
#[test]
#[ignore = "daily"]
fn a_slot_limit_counts_anew_for_every_target_and_before_an_outer_filter() {
    let mut resources = None;
    let (mut game, _) = scene(&mut resources, "slot-source-limit-per-target-world");
    for x in [4, 8] {
        assert!(game.run_command(&format!(
            "summon minecraft:armor_stand {x} 101 0 {{NoGravity:1b,Tags:[\"limited\"]}}"
        )));
    }
    let feet = r#"{type:"limit_slots",limit:1,slot_source:{type:"slot_range",slots:"armor.feet"}}"#;
    assert!(game.run_command(&format!(
        "item fill entity @e[tag=limited] {feet} with minecraft:iron_boots"
    )));
    for x in [4, 8] {
        assert!(game.run_command(&format!(
            "execute if items entity @e[tag=limited,x={x},y=101,z=0,distance=..1] armor.feet minecraft:iron_boots"
        )));
    }
    // The scene's chest holds dirt in slot 1 and stone in slot 3.
    let stone = |limit: i32| {
        format!(
            r#"{{type:"filtered",item_filter:{{items:"minecraft:stone"}},slot_source:{{type:"limit_slots",limit:{limit},slot_source:{{type:"slot_range",slots:"container.*"}}}}}}"#
        )
    };
    let item = |game: &mut Game<'_>| {
        game.slot_get(&Slot::Block([0, 100, 0], 3))
            .map(|stack| stack.item.to_string())
    };
    for (limit, held) in [(3, "minecraft:stone"), (4, "minecraft:emerald")] {
        game.run_command(&format!(
            "item fill block 0 100 0 {} with minecraft:emerald",
            stone(limit)
        ));
        assert_eq!(item(&mut game).as_deref(), Some(held), "{limit}");
    }
}

/// `Codec.INT` gives `limit:1b` and `limit:2.5d` their `Number.intValue()`:
/// a read counts that many slots and a write changes that many.
#[test]
#[ignore = "daily"]
fn a_byte_or_fractional_limit_selects_its_int_value() {
    let mut resources = None;
    let (mut game, _) = scene(&mut resources, "slot-source-numeric-limit-world");
    let source = |limit: &str| {
        format!(
            "{{type:\"limit_slots\",limit:{limit},slot_source:{{type:\"slot_range\",slots:\"container.*\"}}}}"
        )
    };
    for (limit, slots) in [("1b", 1), ("2.5d", 2)] {
        assert!(game.run_command("scoreboard players set #q slotprobe -99"));
        assert!(game.run_command(&format!(
            "execute store result score #q slotprobe run execute if slots block 0 100 0 {}",
            source(limit)
        )));
        assert_eq!(
            game.score.board.score("#q", "slotprobe").unwrap().value,
            slots,
            "{limit}"
        );
    }
    // `/item override` writes the stack over the selected slots and no further:
    // one slot for `1b`, two for `2.5d`, the stone in the fourth slot never.
    let held = |game: &mut Game<'_>| {
        [0, 1, 3].map(|slot| {
            game.slot_get(&Slot::Block([0, 100, 0], slot))
                .map(|stack| (stack.item.to_string(), stack.count))
        })
    };
    let stack = |item: &str, count| Some((format!("minecraft:{item}"), count));
    assert!(game.run_command(&format!(
        "item override block 0 100 0 {} with minecraft:diamond 2",
        source("1b")
    )));
    assert_eq!(
        held(&mut game),
        [stack("diamond", 2), stack("dirt", 2), stack("stone", 7)]
    );
    assert!(game.run_command(&format!(
        "item override block 0 100 0 {} with minecraft:emerald 2",
        source("2.5d")
    )));
    assert_eq!(
        held(&mut game),
        [stack("emerald", 2), None, stack("stone", 7)]
    );
}

/// A command the player types runs as them (`CommandSourceStack.getEntity`),
/// so `source:"this"` is their own slots without an `execute as`.
#[test]
#[ignore = "daily"]
fn a_command_the_player_types_binds_this_to_them() {
    let mut resources = None;
    let (mut game, _) = scene(&mut resources, "slot-source-player-this-world");
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(0.5, 101.0, 0.5),
        )
        .unwrap(),
    );
    assert!(game.command_source.is_none());
    assert!(game.run_command(
        r#"item replace entity @s {type:"slot_range",source:"this",slots:"weapon.mainhand"} with minecraft:stone"#
    ));
    let hand = game.slot_get(&Slot::MainHand).unwrap();
    assert_eq!((&*hand.item, hand.count), ("minecraft:stone", 1));
}
