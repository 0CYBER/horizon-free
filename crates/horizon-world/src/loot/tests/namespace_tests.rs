use super::*;

/// A pack's `filter` hides the root's own loot tables.
#[test]
fn a_pack_filter_hides_the_roots_loot_tables() {
    let root = std::env::temp_dir().join(format!("horizon-loot-filter-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/blocks")).unwrap();
    for name in ["blocks/stone", "blocks/dirt"] {
        fs::write(
            root.join(format!("data/minecraft/loot_table/{name}.json")),
            r#"{"pools":[]}"#,
        )
        .unwrap();
    }
    let filter = crate::pack_filter::PackFilter::from_meta(
        "file/test",
        &serde_json::json!({"filter":{"block":[{"path":"^loot_table/blocks/stone"}]}}),
    )
    .unwrap();
    let hidden = [filter];
    let overlay = PackOverlay {
        hidden: &hidden,
        ..PackOverlay::NONE
    };
    let tables = shared_tables(&root, &overlay).unwrap();
    assert!(!tables.contains_key("minecraft:blocks/stone"));
    assert!(tables.contains_key("minecraft:blocks/dirt"));
    // The unfiltered tables are another load, not the filtered one's.
    assert!(
        shared_tables(&root, &PackOverlay::NONE)
            .unwrap()
            .contains_key("minecraft:blocks/stone")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn conditional_loot_selection_and_cache_follow_the_owning_inventory() {
    let root = std::env::temp_dir().join(format!("horizon-loot-conditions-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/demo/loot_table")).unwrap();
    fs::write(
        root.join("data/demo/loot_table/replaced.json"),
        r#"{"pools":[]}"#,
    )
    .unwrap();
    let conditional = br#"{"neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"package_id"}],"pools":[]}"#.to_vec();
    fs::write(root.join("data/demo/loot_table/base.json"), &conditional).unwrap();
    fs::write(
        root.join("data/demo/loot_table/escaped.json"),
        br#"{"neoforge:conditio\u006es":[{"type":"neoforge:mod_loaded","modid":"package_id"}],"pools":[]}"#,
    ).unwrap();
    let files = vec![
        ("loot_table/demo:replaced".into(), vec![br#"{"pools":[]}"#.to_vec(), conditional]),
        ("loot_table/demo:unknown".into(), vec![br#"{"neoforge:conditions":[{"type":"unsupported"}],"pools":[]}"#.to_vec()]),
        ("tags/demo:item/food".into(), vec![
            br#"{"values":["minecraft:bread"]}"#.to_vec(),
            br#"{"neoforge:conditions":[{"type":"unsupported"}],"replace":true,"values":["minecraft:stone"]}"#.to_vec(),
        ]),
        ("tags/demo:item/absent".into(), vec![br#"{"neoforge:conditions":[{"type":"unsupported"}],"values":[]}"#.to_vec()]),
    ];
    let enabled = crate::conditions::LoadConditions::new(["package_id"]);
    let off = PackOverlay {
        files: &files,
        ..PackOverlay::NONE
    };
    let on = PackOverlay {
        files: &files,
        conditions: &enabled,
        hidden: &[],
    };
    let absent = shared_tables(&root, &off).unwrap();
    assert!(!absent.contains_key("demo:base"));
    assert!(!absent.contains_key("demo:escaped"));
    assert!(!absent.contains_key("demo:replaced")); // No lower-pack fallback.
    let present = shared_tables(&root, &on).unwrap();
    assert!(!Arc::ptr_eq(&absent, &present));
    assert!(present.contains_key("demo:base"));
    assert!(present.contains_key("demo:escaped"));
    assert!(present.contains_key("demo:replaced"));
    assert!(!present.contains_key("demo:unknown"));
    assert!(Arc::ptr_eq(&absent, &shared_tables(&root, &off).unwrap()));
    fs::write(
        root.join("items.json"),
        r#"{"minecraft:bread":{},"minecraft:stone":{}}"#,
    )
    .unwrap();
    let defaults = crate::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &off, &defaults).unwrap();
    assert_eq!(loot.tag("item", "demo:food"), ["minecraft:stone"]);
    assert!(
        loot.tag_names_of("item")
            .iter()
            .any(|name| name == "demo:absent")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn set_enchantments_replaces_the_levels() {
    let mut stack = LootStack::new("minecraft:enchanted_book");
    let stored = Tag::compound([
        ("minecraft:sharpness", Tag::Int(1)),
        ("minecraft:thorns", Tag::Int(1)),
    ]);
    stack
        .components
        .push(("minecraft:stored_enchantments".into(), Some(stored)));
    let map = serde_json::json!({"minecraft:sharpness": 2, "minecraft:unbreaking": 3});
    set_enchantments(&mut stack, map.as_object().unwrap(), false, |value| {
        value.as_i64().unwrap_or(0) as i32
    });
    assert_eq!(
        stack.enchantments,
        [
            ("minecraft:sharpness".to_owned(), 2),
            ("minecraft:thorns".to_owned(), 1),
            ("minecraft:unbreaking".to_owned(), 3),
        ]
    );
}

/// `SetEnchantmentsFunction` with `add`: the provider's level is added
/// to the one already on the stack, the sum (or the provider's alone,
/// without `add`) clamped to 0..=255, and a clamped 0 takes the entry
/// away (`ItemEnchantments.Mutable.set`) — no reference to any
/// enchantment's own maximum anywhere.
#[test]
fn set_enchantments_adds_clamps_and_removes_at_zero() {
    let mut stack = LootStack::new("minecraft:diamond_sword");
    stack.enchantments.push(("minecraft:sharpness".into(), 250));
    stack.enchantments.push(("minecraft:mending".into(), 1));
    stack.enchantments.push(("minecraft:looting".into(), 1));
    let map = serde_json::json!({
        "minecraft:sharpness": 10,
        "minecraft:mending": -1,
        // 1 + MAX_VALUE wraps negative, removing the enchantment.
        "minecraft:looting": i32::MAX,
        "minecraft:unbreaking": 300,
    });
    set_enchantments(&mut stack, map.as_object().unwrap(), true, |value| {
        value.as_i64().unwrap_or(0) as i32
    });
    assert_eq!(
        stack.enchantments,
        [
            ("minecraft:sharpness".to_owned(), 255),
            ("minecraft:unbreaking".to_owned(), 255),
        ]
    );
    // Without `add` the same map replaces: 10, gone at a negative
    // provider clamped to 0, and 255 for the over-maximum provider.
    let map = serde_json::json!({
        "minecraft:sharpness": 10,
        "minecraft:unbreaking": -3,
    });
    set_enchantments(&mut stack, map.as_object().unwrap(), false, |value| {
        value.as_i64().unwrap_or(0) as i32
    });
    assert_eq!(stack.enchantments, [("minecraft:sharpness".to_owned(), 10)]);
}

/// The same root and packs share one map while it is held; other packs
/// get their own.
#[test]
fn loot_tables_are_shared_per_root_and_packs() {
    let root = std::env::temp_dir().join(format!("horizon-loot-share-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/chests")).unwrap();
    fs::write(
        root.join("data/minecraft/loot_table/chests/a.json"),
        r#"{"pools": []}"#,
    )
    .unwrap();
    let first = shared_tables(&root, &PackOverlay::NONE).unwrap();
    let again = shared_tables(&root, &PackOverlay::NONE).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    assert!(first.contains_key("minecraft:chests/a"));
    let files = [(
        "loot_table/minecraft:chests/b".to_owned(),
        vec![br#"{"pools": []}"#.to_vec()],
    )];
    let packs = shared_tables(&root, &PackOverlay::new(&files)).unwrap();
    assert!(!Arc::ptr_eq(&first, &packs));
    assert!(packs.contains_key("minecraft:chests/b"));
    // A table changed at the same path while `first` is still held: the
    // new file is read, not the held map.
    fs::write(
        root.join("data/minecraft/loot_table/chests/a.json"),
        r#"{"pools": [], "random_sequence": "minecraft:chests/a"}"#,
    )
    .unwrap();
    let changed = shared_tables(&root, &PackOverlay::NONE).unwrap();
    assert!(!Arc::ptr_eq(&first, &changed));
    assert!(
        changed["minecraft:chests/a"]
            .get("random_sequence")
            .is_some()
    );
    assert!(first["minecraft:chests/a"].get("random_sequence").is_none());
    let _ = fs::remove_dir_all(&root);
}

/// A table kept as its text reads back as the file's JSON (floats, big
/// integers, nesting, key order); a file that is not JSON still fails
/// the load.
#[test]
fn loot_tables_read_back_as_loaded() {
    let root = std::env::temp_dir().join(format!("horizon-loot-text-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table/blocks");
    fs::create_dir_all(&dir).unwrap();
    let table = r#"{"type": "minecraft:block", "pools": [{"rolls": 1.5,
        "bonus_rolls": 0.1, "entries": [{"type": "minecraft:item", "name": "minecraft:stone",
        "weight": 9007199254740993, "functions": [{"function": "minecraft:set_count",
        "count": {"type": "minecraft:uniform", "min": -2.25e-7, "max": 1e300}}]}]}],
        "z": null, "a": [true, false, "\u00e9\n"]}"#;
    fs::write(dir.join("stone.json"), table).unwrap();
    let tables = shared_tables(&root, &PackOverlay::NONE).unwrap();
    let expected: Value = serde_json::from_str(table).unwrap();
    assert_eq!(tables.get("minecraft:blocks/stone"), Some(&expected));
    assert_eq!(tables.len(), 1);
    assert!(tables.get("minecraft:blocks/dirt").is_none());
    drop(tables);
    fs::write(dir.join("dirt.json"), r#"{"pools": [}"#).unwrap();
    assert!(shared_tables(&root, &PackOverlay::NONE).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn empty_registries_reject_required_members_but_keep_optional_tags_empty() {
    let root = std::env::temp_dir().join(format!("loot-empty-tags-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let data = root.join("data/minecraft");
    fs::create_dir_all(data.join("enchantment")).unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    fs::write(data.join("enchantment/sharpness.json"), "{}").unwrap();
    for (kind, member) in [("enchantment", "sharpness"), ("item", "stone")] {
        let tags = data.join("tags").join(kind);
        fs::create_dir_all(&tags).unwrap();
        fs::write(
            tags.join("required.json"),
            serde_json::json!({"values": [member]}).to_string(),
        )
        .unwrap();
        fs::write(
            tags.join("optional.json"),
            serde_json::json!({"values": [{"id": member, "required": false}]}).to_string(),
        )
        .unwrap();
    }
    let defaults = crate::item_defaults::read(&root).unwrap();
    let base = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    assert!(base.in_tag("enchantment", "minecraft:required", "minecraft:sharpness"));
    let filter = crate::pack_filter::PackFilter::from_meta(
        "file/no_enchantments",
        &serde_json::json!({"filter":{"block":[{"path":"^enchantment/"}]}}),
    )
    .unwrap();
    let overlay = PackOverlay {
        hidden: &[filter],
        ..PackOverlay::NONE
    };
    let filtered = LootData::load(&root, &overlay, &defaults).unwrap();
    for kind in ["item", "enchantment"] {
        assert_eq!(filtered.tag_names_of(kind), ["minecraft:optional"]);
        assert!(filtered.members(kind, "minecraft:optional").is_empty());
    }
    fs::remove_dir_all(root).unwrap();
}

/// A content mod's enchantments (`data/<ns>/enchantment/`) load beside
/// vanilla's, and a world's pack replaces one.
#[test]
fn loads_every_namespace_enchantments() {
    let root = std::env::temp_dir().join(format!("horizon-loot-enchant-ns-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let files = [
        ("items.json", r#"{"minecraft:diamond_hoe": {}}"#),
        ("data/harvestmod/enchantment/tools/broken.json", "{"),
        (
            "data/minecraft/enchantment/mending.json",
            r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 1}"#,
        ),
        (
            "data/harvestmod/enchantment/scythe.json",
            r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 3}"#,
        ),
        (
            "data/harvestmod/enchantment/tools/sweep.json",
            r#"{"supported_items": "minecraft:diamond_hoe", "max_level": 1}"#,
        ),
    ];
    write_test_pack(&root, &files);
    // A valid folder or namespace named enchantment must not change another kind's error policy.
    let unrelated = root.join("data/enchantment/recipe/enchantment/broken.json");
    fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
    fs::write(&unrelated, b"{").unwrap();
    assert!(
        load_kind(
            &root.join("data"),
            "recipe",
            &mut HashMap::new(),
            &PackOverlay::NONE
        )
        .is_err()
    );
    fs::remove_file(unrelated).unwrap();
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let level = |data: &LootData, name: &str| {
        data.enchantments
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.max_level)
    };
    assert_eq!(level(&data, "minecraft:mending"), Some(1));
    assert_eq!(level(&data, "harvestmod:scythe"), Some(3));
    assert_eq!(level(&data, "harvestmod:tools/broken"), None);
    assert_eq!(level(&data, "harvestmod:tools/sweep"), Some(1));
    let pack = vec![(
        "enchantment/harvestmod:scythe".to_owned(),
        vec![br#"{"supported_items": "minecraft:diamond_hoe", "max_level": 5}"#.to_vec()],
    )];
    let data = LootData::load(&root, &PackOverlay::new(&pack), &defaults).unwrap();
    assert_eq!(level(&data, "harvestmod:scythe"), Some(5));
    let _ = fs::remove_dir_all(&root);
}

/// A content mods' root: the mods' loot tables and tags load beside
/// vanilla's, under their own namespaces.
#[test]
fn loads_every_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-loot-ns-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let files = [
        ("items.json", r#"{"minecraft:bread": {}}"#),
        (
            "data/minecraft/loot_table/chests/village.json",
            r#"{"pools": []}"#,
        ),
        (
            "data/kaisyn/loot_table/village/forest/house.json",
            r#"{"pools": []}"#,
        ),
        (
            "data/kaisyn/tags/item/food.json",
            r#"{"values": ["minecraft:bread"]}"#,
        ),
    ];
    write_test_pack(&root, &files);
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    assert!(data.has_table("minecraft:chests/village"));
    assert!(data.has_table("kaisyn:village/forest/house"));
    assert!(!data.has_table("minecraft:village/forest/house"));
    assert!(data.in_tag("item", "kaisyn:food", "minecraft:bread"));
    // Rolls and weights written as floats (Towns and Towers' tables).
    let table = r#"{"pools": [{"rolls": {"type": "minecraft:uniform", "min": 3.0, "max": 3.0},
        "entries": [{"type": "minecraft:item", "name": "minecraft:bread", "weight": 2.0}]}]}"#;
    fs::write(
        root.join("data/kaisyn/loot_table/village/forest/house.json"),
        table,
    )
    .unwrap();
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let filled = data.fill("kaisyn:village/forest/house", 1, 27, None);
    let count: i32 = filled.iter().flatten().map(|s| s.count).sum();
    assert_eq!(count, 3);
    let _ = fs::remove_dir_all(&root);
}

/// Furnace drops read the recipes too: a mod's recipe that asks for an item or a tag is
/// answered from the load's own items, and leaves no error that would refuse the world.
#[test]
fn furnace_drops_answer_recipe_conditions_about_items() {
    let root = std::env::temp_dir().join(format!("horizon-loot-smelting-{}", std::process::id()));
    let files = [
        (
            "items.json",
            r#"{"minecraft:raw_iron": {}, "gem:ore": {}, "gem:ingot": {}}"#,
        ),
        (
            "data/gem/tags/item/ores.json",
            r#"{"values": ["gem:ore", {"id": "gem:absent", "required": false}]}"#,
        ),
        (
            "data/gem/tags/item/none.json",
            r#"{"values": [{"id": "gem:absent", "required": false}]}"#,
        ),
    ];
    write_test_pack(&root, &files);
    let recipe = |name: &str, condition: Value| {
        let file = serde_json::json!({"type": "minecraft:smelting", "neoforge:conditions": [condition],
            "ingredient": format!("gem:from_{name}"), "result": {"id": "gem:ingot"}});
        (format!("recipe/gem:{name}"), vec![file.to_string().into()])
    };
    let files = [
        recipe(
            "present",
            serde_json::json!({"type": "neoforge:item_exists", "item": "gem:ore"}),
        ),
        recipe(
            "absent",
            serde_json::json!({"type": "neoforge:item_exists", "item": "gem:absent"}),
        ),
        recipe(
            "empty",
            serde_json::json!({"type": "neoforge:tag_empty", "tag": "gem:none"}),
        ),
        recipe(
            "filled",
            serde_json::json!({"type": "neoforge:tag_empty", "tag": "gem:ores"}),
        ),
    ];
    let conditions = crate::conditions::LoadConditions::new(["gem"]).with_diagnostics();
    let overlay = PackOverlay {
        conditions: &conditions,
        ..PackOverlay::new(&files)
    };
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &overlay, &defaults).unwrap();
    let smelted: Vec<_> = data.smelting.iter().map(|(from, ..)| from).collect();
    assert_eq!(
        smelted,
        [
            &serde_json::json!("gem:from_empty"),
            &serde_json::json!("gem:from_present")
        ]
    );
    assert_eq!(conditions.check_resource_errors("recipe"), Ok(()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn component_functions_decode_json_to_ordered_nbt_patches() {
    let root = std::env::temp_dir().join(format!("horizon-loot-patches-{}", std::process::id()));
    let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone","modifier":[
        {"type":"minecraft:set_components","components":{"test:value":7}},
        {"type":"minecraft:set_components","components":{"test:value":null}},
        {"type":"minecraft:set_components","components":{"test:value":[7]}}
    ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:stone":{}}"#),
        ("data/minecraft/loot_table/patches.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:patches", 7, 27, None);
    let stack = filled.iter().flatten().next().unwrap();
    assert_eq!(
        stack.components,
        vec![
            ("test:value".into(), Some(Tag::Byte(7))),
            ("test:value".into(), None),
            ("test:value".into(), Some(Tag::List(vec![Tag::Byte(7)]))),
        ]
    );
    fs::remove_dir_all(root).unwrap();
}

/// `SetInstrumentFunction`: a goat horn from a loot table gets one of the options as its instrument.
/// `SetCustomModelDataFunction`: each of the model data's four lists goes
/// through its `ListOperation` over the component the stack already has -
/// floats appended, flags and strings replaced, a colour inserted first -
/// and the lists no operation names are left as the earlier function wrote
/// them.
#[test]
fn set_custom_model_data_applies_each_list_operation() {
    let root = std::env::temp_dir().join(format!("horizon-loot-cmd-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:custom_model_data": {"floats": [1.0], "strings": ["old"]}}},
            {"type": "minecraft:set_components", "components": {"minecraft:custom_model_data": {"floats": [3.0], "strings": ["old"]}}},
            {"type": "minecraft:set_custom_model_data",
             "floats": {"mode": "append", "values": [{"type": "minecraft:constant", "value": 2.0}]},
             "flags": {"mode": "replace_all", "values": [true]},
             "strings": {"mode": "replace_all", "values": ["new"]},
             "colors": {"mode": "insert", "offset": 0, "values": [{"type": "minecraft:constant", "value": 16711680}]}}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:stick": {}}"#),
        ("data/minecraft/loot_table/chests/model.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/model", 3, 27, None);
    let stack = filled.iter().flatten().next().expect("a stick");
    let component: Vec<_> = stack
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:custom_model_data")
        .collect();
    assert_eq!(component.len(), 1, "{:?}", stack.components);
    let component = horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap();
    assert_eq!(component["floats"], serde_json::json!([3.0, 2.0]));
    let Some(Tag::Compound(fields)) = &stack
        .components
        .iter()
        .find(|(id, _)| id == "minecraft:custom_model_data")
        .unwrap()
        .1
    else {
        panic!("model data must be a compound")
    };
    assert_eq!(
        fields.get(&"flags".into()),
        Some(&Tag::List(vec![Tag::Byte(1)]))
    );
    assert_eq!(component["strings"], serde_json::json!(["new"]));
    assert_eq!(component["colors"], serde_json::json!([16711680]));
    let mut saved = LootStack::new("minecraft:stick");
    let id = "minecraft:custom_model_data";
    let old = Tag::compound([
        ("colors", Tag::IntArray(vec![255])),
        ("flags", Tag::ByteArray(vec![1])),
        ("floats", Tag::LongArray(vec![2])),
    ]);
    saved.components.push((id.into(), Some(old)));
    let append = serde_json::json!({"type":"minecraft:set_custom_model_data",
        "colors":{"mode":"append","values":[[1,0,0],[0,1,0],[0.2,0.4,0.6],[0.5,0,1],65280]},
        "flags":{"mode":"append","values":[false]},
        "floats":{"mode":"append","values":[1.5]}});
    let after = data.run_function(&append, saved, &mut LegacyRandom::new(1));
    let content = Tag::Compound(data.compound(&after, id));
    assert_eq!(
        content.get("flags"),
        Some(&Tag::List(vec![Tag::Byte(1), Tag::Byte(0)]))
    );
    let content = horizon_core::json_nbt::tag_to_json(&content).unwrap();
    assert_eq!(content["floats"], serde_json::json!([2.0, 1.5]));
    assert_eq!(
        content["colors"],
        serde_json::json!([255, -65536, -16711936, -13408615, -8453889, 65280])
    );
    let _ = fs::remove_dir_all(&root);
}

/// The edges `ListOperation` names but a table rarely reaches: a section
/// replacement of a known size, and an offset past the end, which vanilla
/// logs and ignores instead of failing the roll.
#[test]
fn list_operations_replace_a_section_and_ignore_a_far_offset() {
    let int = |v: &Value| v.as_i64().unwrap() as i32;
    let section = serde_json::json!({
        "mode": "replace_section", "offset": 1, "size": 1, "values": [9],
    });
    assert_eq!(list_operation(&section, vec![1, 2, 3], int), [1, 9, 3]);
    // No size: the new values' own length.
    let section = serde_json::json!({"mode": "replace_section", "offset": 0, "values": [7, 8]});
    assert_eq!(list_operation(&section, vec![1, 2, 3], int), [7, 8, 3]);
    // Past the end: nothing changes.
    let past = serde_json::json!({"mode": "insert", "offset": 9, "values": [4]});
    assert_eq!(list_operation(&past, vec![1, 2], int), [1, 2]);
    // A mode the codec would refuse reads as a replacement.
    let unknown = serde_json::json!({"mode": "sideways", "values": [5]});
    assert_eq!(list_operation(&unknown, vec![1, 2], int), [5]);
}

/// `SetLoreFunction`: a loot table's lines join the `minecraft:lore`
/// component an earlier function wrote when the mode appends, and are the
/// whole list when it does not; the item layer reads the component back
/// for the tooltip.
#[test]
fn set_lore_appends_and_replaces_the_lore_lines() {
    let root = std::env::temp_dir().join(format!("horizon-loot-lore-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:lore": [{"text": "old"}]}},
            {"type": "minecraft:set_lore", "mode": "append", "lore": [{"text": "new"}]}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:stick": {}}"#),
        ("data/minecraft/loot_table/chests/lore.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/lore", 3, 27, None);
    let stack = filled.iter().flatten().next().expect("a stick");
    let component: Vec<_> = stack
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:lore")
        .collect();
    assert_eq!(component.len(), 1, "{:?}", stack.components);
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!([{"text": "old"}, {"text": "new"}])
    );
    // `replace_all`: the function's lines are the whole list.
    fs::write(
        root.join("data/minecraft/loot_table/chests/lore.json"),
        table.replace(r#""mode": "append""#, r#""mode": "replace_all""#),
    )
    .unwrap();
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/lore", 3, 27, None);
    let stack = filled.iter().flatten().next().expect("a stick");
    let component: Vec<_> = stack
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:lore")
        .collect();
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!([{"text": "new"}])
    );
    let _ = fs::remove_dir_all(&root);
}

/// `SetBannerPatternFunction`: a banner from a loot table gets the layers
/// the table names - over the ones an earlier function wrote when the
/// function appends, and alone when it does not.
#[test]
fn set_banner_pattern_writes_the_layers() {
    let root = std::env::temp_dir().join(format!("horizon-loot-banner-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:white_banner",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:banner_patterns": [{"pattern": "minecraft:stripe_bottom", "color": "red"}]}},
            {"type": "minecraft:set_banner_pattern", "append": true,
             "patterns": [{"pattern": "minecraft:border", "color": "blue"}]}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:white_banner": {}}"#),
        ("data/minecraft/loot_table/chests/banner.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/banner", 5, 27, None);
    let banner = filled.iter().flatten().next().expect("a banner");
    let component: Vec<_> = banner
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:banner_patterns")
        .collect();
    assert_eq!(component.len(), 1, "{:?}", banner.components);
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!([
            {"pattern": "minecraft:stripe_bottom", "color": "red"},
            {"pattern": "minecraft:border", "color": "blue"},
        ])
    );
    // Without `append` the function's layers are the whole list.
    let table = table.replace(r#""append": true,"#, r#""append": false,"#);
    fs::write(
        root.join("data/minecraft/loot_table/chests/banner.json"),
        table,
    )
    .unwrap();
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/banner", 5, 27, None);
    let banner = filled.iter().flatten().next().expect("a banner");
    let component: Vec<_> = banner
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:banner_patterns")
        .collect();
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!([{"pattern": "minecraft:border", "color": "blue"}])
    );
    let _ = fs::remove_dir_all(&root);
}

/// `SetBookCoverFunction`: a written book from a loot table carries the
/// title (raw text) and author the table names, over a component that is
/// already there, keeping its pages.
#[test]
fn set_book_cover_titles_the_written_book() {
    let root = std::env::temp_dir().join(format!("horizon-loot-book-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:written_book_content": {"title": {"raw": "Old"}, "author": "Nobody", "pages": [{"raw": "page one"}]}}},
            {"type": "minecraft:set_book_cover", "title": {"raw": "A Guide"}, "author": "Cartographer", "generation": 2}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:written_book": {}}"#),
        ("data/minecraft/loot_table/chests/book.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/book", 7, 27, None);
    let book = filled.iter().flatten().next().expect("a book");
    let content: Vec<_> = book
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:written_book_content")
        .collect();
    assert_eq!(content.len(), 1, "{:?}", book.components);
    let content = horizon_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap();
    assert_eq!(content["title"]["raw"], "A Guide");
    assert_eq!(content["author"], "Cartographer");
    assert_eq!(content["generation"], 2);
    // The pages an earlier function wrote are still the book's.
    assert_eq!(content["pages"][0]["raw"], "page one");
    let _ = fs::remove_dir_all(&root);
}

/// `SetBookCoverFunction` starts from `WrittenBookContent.EMPTY` when the
/// stack has no content: blank title and author, and resolved. Content that
/// is there and unresolved stays so.
#[test]
fn set_book_cover_starts_from_resolved_empty_content() {
    let root = std::env::temp_dir().join(format!("horizon-loot-cover-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [
        {"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
            "modifier": [{"type": "minecraft:set_book_cover", "author": "Ada"}]}]},
        {"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:paper",
            "modifier": [
                {"type": "minecraft:set_written_book_pages", "mode": "append", "pages": [{"raw": "page one"}]},
                {"type": "minecraft:set_book_cover", "title": {"raw": "Notes"}}
            ]}]}
    ]}"#;
    let files = [
        (
            "items.json",
            r#"{"minecraft:written_book": {}, "minecraft:paper": {}}"#,
        ),
        ("data/minecraft/loot_table/chests/cover.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/cover", 7, 27, None);
    let content = |item: &str| {
        let stack = filled.iter().flatten().find(|s| s.item() == item);
        let tag = stack
            .expect("the item")
            .components
            .iter()
            .find(|(k, _)| k == "minecraft:written_book_content")
            .and_then(|(_, v)| v.clone())
            .expect("written book content");
        horizon_core::json_nbt::tag_to_json(&tag).unwrap()
    };
    let fresh = content("minecraft:written_book");
    assert_eq!(fresh["resolved"], 1, "{fresh}");
    assert_eq!(fresh["title"]["raw"], "", "{fresh}");
    assert_eq!(fresh["author"], "Ada", "{fresh}");
    let paged = content("minecraft:paper");
    assert!(paged.get("resolved").is_none(), "{paged}");
    assert_eq!(paged["title"]["raw"], "Notes", "{paged}");
    let _ = fs::remove_dir_all(&root);
}

/// `SetWrittenBookPagesFunction`: the function's pages go through its
/// `ListOperation` over the written book content an earlier function
/// wrote, keeping the title and author; the item layer reads the content
/// into the book's fields.
#[test]
fn set_written_book_pages_applies_the_page_operation() {
    let root = std::env::temp_dir().join(format!("horizon-loot-pages-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:written_book",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:written_book_content": {"title": {"raw": "A Guide"}, "author": "Cartographer", "pages": [{"raw": "page one"}]}}},
            {"type": "minecraft:set_written_book_pages", "mode": "append", "pages": [{"raw": "page two"}]}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:written_book": {}}"#),
        ("data/minecraft/loot_table/chests/pages.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/pages", 11, 27, None);
    let book = filled.iter().flatten().next().expect("a book");
    let content: Vec<_> = book
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:written_book_content")
        .collect();
    assert_eq!(content.len(), 1, "{:?}", book.components);
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!({
            "title": {"raw": "A Guide"},
            "author": "Cartographer",
            "pages": [{"raw": "page one"}, {"raw": "page two"}],
        })
    );
    // `replace_all`: the function's pages are the whole list.
    fs::write(
        root.join("data/minecraft/loot_table/chests/pages.json"),
        table.replace(r#""mode": "append""#, r#""mode": "replace_all""#),
    )
    .unwrap();
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/pages", 11, 27, None);
    let book = filled.iter().flatten().next().expect("a book");
    let content: Vec<_> = book
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:written_book_content")
        .collect();
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(content[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!({
            "title": {"raw": "A Guide"},
            "author": "Cartographer",
            "pages": [{"raw": "page two"}],
        })
    );
    let _ = fs::remove_dir_all(&root);
}

/// `SetWritableBookPagesFunction`: the function's pages go through its
/// `ListOperation` over the writable book content an earlier function
/// wrote, keeping it when the mode appends and replacing it otherwise;
/// an insert past the end leaves the pages as they were. The item layer
/// reads the content into the book's editable pages.
#[test]
fn set_writable_book_pages_applies_the_page_operation() {
    let root = std::env::temp_dir().join(format!(
        "horizon-loot-writable-pages-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table/chests")).unwrap();
    fs::write(
        root.join("items.json"),
        r#"{"minecraft:writable_book": {}}"#,
    )
    .unwrap();
    let pages = |function: &str| {
        let table = format!(
            r#"{{"pools": [{{"rolls": 1, "entries": [{{"type": "minecraft:item", "name": "minecraft:writable_book",
                "modifier": [
                    {{"type": "minecraft:set_components", "components": {{"minecraft:writable_book_content": {{"pages": [{{"raw": "page one"}}]}}}}}},
                    {function}
                ]}}]}}]}}"#
        );
        fs::write(
            root.join("data/minecraft/loot_table/chests/writable.json"),
            table,
        )
        .unwrap();
        let data = load_test_loot(&root);
        let filled = data.fill("minecraft:chests/writable", 5, 27, None);
        let book = filled.iter().flatten().next().expect("a book");
        let content: Vec<_> = book
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:writable_book_content")
            .collect();
        assert_eq!(content.len(), 1, "{:?}", book.components);
        match &content[0].1 {
            Some(horizon_core::nbt::Tag::Compound(map)) => map
                .get(&"pages".into())
                .map_or(serde_json::Value::Null, crate::worldgen::tag_json),
            _ => serde_json::Value::Null,
        }
    };
    assert_eq!(
        pages(
            r#"{"type": "minecraft:set_writable_book_pages", "mode": "append", "pages": [{"raw": "page two"}]}"#
        ),
        serde_json::json!([{"raw": "page one"}, {"raw": "page two"}])
    );
    assert_eq!(
        pages(
            r#"{"type": "minecraft:set_writable_book_pages", "mode": "replace_all", "pages": [{"raw": "page three"}]}"#
        ),
        serde_json::json!([{"raw": "page three"}])
    );
    // An insert past the end is logged and ignored in vanilla, so the
    // earlier content is still the book's content.
    assert_eq!(
        pages(
            r#"{"type": "minecraft:set_writable_book_pages", "mode": "insert", "offset": 9, "pages": [{"raw": "page four"}]}"#
        ),
        serde_json::json!([{"raw": "page one"}])
    );
    let _ = fs::remove_dir_all(&root);
}

/// `SetInstrumentFunction`: a goat horn from a loot table gets one of the options as its instrument.
#[test]
fn set_instrument_picks_one_of_its_options() {
    let root = std::env::temp_dir().join(format!("horizon-loot-horn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r##"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:goat_horn",
        "modifier": [{"type": "minecraft:set_instrument", "options": ["minecraft:ponder_goat_horn", "minecraft:sing_goat_horn"]}]}]}]}"##;
    let files = [
        ("items.json", r#"{"minecraft:goat_horn": {}}"#),
        ("data/minecraft/loot_table/chests/horn.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let mut seen = std::collections::BTreeSet::new();
    for seed in (0..40).map(|n| n * 7_919) {
        let filled = data.fill("minecraft:chests/horn", seed, 27, None);
        let horn = filled.iter().flatten().next().expect("a horn");
        let instrument: Vec<_> = horn
            .components
            .iter()
            .filter(|(k, _)| k == "minecraft:instrument")
            .collect();
        assert_eq!(instrument.len(), 1, "{:?}", horn.components);
        seen.insert(match &instrument[0].1 {
            Some(Tag::String(id)) => id.to_string_lossy(),
            _ => panic!("instrument"),
        });
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        ["minecraft:ponder_goat_horn", "minecraft:sing_goat_horn"]
    );
    let _ = fs::remove_dir_all(&root);
}

// `content_id`'s tag key shape (`tags/<ns>:<registry>/<path>`) through
// `tag_kind`: the id loses the registry segment, keeps the namespace.
#[test]
fn tag_kind_yields_tag_loader_ids_for_content_id_keys() {
    let overlay = PackOverlay {
        conditions: &crate::conditions::LoadConditions::vanilla(),
        files: &[
            (
                "tags/minecraft:item/food".to_owned(),
                vec![br#"{"values": ["minecraft:bread"]}"#.to_vec()],
            ),
            (
                "tags/minecraft:enchantment/trades/desert_common".to_owned(),
                vec![br#"{"values": ["minecraft:infinity"]}"#.to_vec()],
            ),
        ],
        hidden: &[],
    };
    let item: Vec<_> = overlay.tag_kind("item").map(|(id, _)| id).collect();
    assert_eq!(item, ["minecraft:food"]);
    let enchantment: Vec<_> = overlay.tag_kind("enchantment").map(|(id, _)| id).collect();
    assert_eq!(enchantment, ["minecraft:trades/desert_common"]);
    // Another registry's files stay out.
    assert_eq!(overlay.tag_kind("instrument").count(), 0);
}

/// A pack's tag file joins the game's own in `TagLoader` order, and its
/// `replace` drops what the lower sources put in.
#[test]
fn pack_tags_join_and_replace_the_game_own() {
    let root = std::env::temp_dir().join(format!("horizon-loot-tag-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/tags/item")).unwrap();
    fs::write(
        root.join("items.json"),
        r#"{"minecraft:bread":{},"minecraft:cookie":{},"minecraft:kelp":{},"minecraft:apple":{}}"#,
    )
    .unwrap();
    fs::write(
        root.join("data/minecraft/tags/item/food.json"),
        r#"{"values": ["minecraft:bread", "minecraft:cookie"]}"#,
    )
    .unwrap();
    let overlay = PackOverlay {
        conditions: &crate::conditions::LoadConditions::vanilla(),
        files: &[(
            "tags/minecraft:item/food".to_owned(),
            vec![
                br#"{"values": ["minecraft:kelp"]}"#.to_vec(),
                br#"{"replace": true, "values": ["minecraft:apple"]}"#.to_vec(),
            ],
        )],
        hidden: &[],
    };
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &overlay, &defaults).unwrap();
    assert!(data.in_tag("item", "minecraft:food", "minecraft:apple"));
    assert!(!data.in_tag("item", "minecraft:food", "minecraft:bread"));
    assert!(!data.in_tag("item", "minecraft:food", "minecraft:kelp"));
    let _ = fs::remove_dir_all(&root);
}
/// `ToggleTooltips`: a loot table's toggles show the components an earlier
/// display hid and hide the ones it shows; the item layer reads the
/// `minecraft:tooltip_display` component back for its tooltip.
#[test]
fn toggle_tooltips_rewrites_the_hidden_components() {
    let root = std::env::temp_dir().join(format!("horizon-loot-tooltip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:tooltip_display": {"hidden_components": ["minecraft:enchantments"]}}},
            {"type": "minecraft:toggle_tooltips", "toggles": {"minecraft:enchantments": true, "minecraft:lore": false}}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:stick": {}}"#),
        ("data/minecraft/loot_table/chests/tooltip.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/tooltip", 13, 27, None);
    let stack = filled.iter().flatten().next().expect("a stick");
    let display: Vec<_> = stack
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:tooltip_display")
        .collect();
    assert_eq!(display.len(), 1, "{:?}", stack.components);
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(display[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!({"hidden_components": ["minecraft:lore"]})
    );
    let _ = fs::remove_dir_all(&root);
}

/// `SetCustomDataFunction`: a loot table's compound merges into the
/// `minecraft:custom_data` component an earlier function wrote, a nested
/// compound key by key and a plain value replaced, the tag given as an
/// object or as SNBT text; the item layer reads the component from `other`.
#[test]
fn set_custom_data_merges_into_the_component() {
    let root = std::env::temp_dir().join(format!("horizon-loot-data-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
        "modifier": [
            {"type": "minecraft:set_components", "components": {"minecraft:custom_data": {"a": {"b": 1}, "c": 1}}},
            {"type": "minecraft:set_custom_data", "tag": {"a": {"d": 2}, "c": 2}},
            {"type": "minecraft:set_custom_data", "tag": "{a:{e:3b},f:\"x\"}"}
        ]}]}]}"#;
    let files = [
        ("items.json", r#"{"minecraft:stick": {}}"#),
        ("data/minecraft/loot_table/chests/data.json", table),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let filled = data.fill("minecraft:chests/data", 17, 27, None);
    let stack = filled.iter().flatten().next().expect("a stick");
    let component: Vec<_> = stack
        .components
        .iter()
        .filter(|(k, _)| k == "minecraft:custom_data")
        .collect();
    assert_eq!(component.len(), 1, "{:?}", stack.components);
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(component[0].1.as_ref().unwrap()).unwrap(),
        serde_json::json!({"a": {"b": 1, "d": 2, "e": 3}, "c": 2, "f": "x"})
    );
    let _ = fs::remove_dir_all(&root);
}
