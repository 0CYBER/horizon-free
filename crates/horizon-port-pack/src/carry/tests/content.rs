/// What the game would refuse in a content mod stays out of the carry, so
/// the rest of the mod loads: a helper script among the assets, and a block
/// whose template the game doesn't have.
#[test]
fn content_the_game_refuses_stays_out() {
    let dir = temp_dir("refused");
    let jar = dir.join("refused.jar");
    write_jar(
        &jar,
        &[
            (
                "assets/example/blockstates/track.json",
                br#"{"variants":{"waterlogged=false":{"model":"example:block/track"}}}"#,
            ),
            (
                "assets/example/blockstates/stone.json",
                br#"{"variants":{"":{"model":"example:block/stone"}}}"#,
            ),
            (
                "assets/example/textures/block/generate_colors.sh",
                b"#!/bin/sh\nmagick convert a.png b.png\n",
            ),
            ("assets/example/textures/block/stone.png", b"png"),
        ],
    );
    let out = dir.join("work/mods/example");
    let info = example_jar();
    let game_has = |b: &str| b != "minecraft:iron_chain";
    let report = carry(
        &jar,
        &info,
        &out,
        None,
        &game_has,
        &STANDALONE,
        &BTreeMap::new(),
    )
    .unwrap();
    let script = "assets/example/textures/block/generate_colors.sh";
    assert!(
        report.unreadable[script].contains("executable"),
        "{:?}",
        report.unreadable
    );
    assert!(!out.join("carry").join(script).exists());
    assert!(
        out.join("carry/assets/example/textures/block/stone.png")
            .exists()
    );
    assert_eq!(report.blocks["stone"], "minecraft:stone");
    assert!(
        report.blocks_unknown["track"].contains("minecraft:iron_chain"),
        "{:?}",
        report.blocks_unknown
    );
    assert!(
        !out.join("carry/data/example/horizon/block/track.json")
            .exists()
    );
    let _ = fs::remove_dir_all(&dir);
}

/// A small NeoForge jar carried over is a content mod Horizon loads.
#[test]
fn carried_jar_is_a_content_mod() {
    let dir = temp_dir("port-pack");
    let jar = dir.join("gem-1.0.jar");
    let files: &[(&str, &str)] = &[
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\ndisplayName = \"Gem\"\n",
        ),
        ("com/example/gem/Gem.class", "not real bytecode"),
        (
            "assets/gem/blockstates/gem_block.json",
            r#"{"variants": {"": {"model": "gem:block/gem_block"}}}"#,
        ),
        (
            "assets/gem/blockstates/gem_door.json",
            r#"{"variants": {"facing=east,half=lower,hinge=left,open=false,powered=false": {"model": "gem:block/gem_door"}}}"#,
        ),
        (
            "assets/gem/blockstates/gem_core.json",
            r#"{"variants": {"charge=1": {"model": "gem:block/gem_core"}}}"#,
        ),
        (
            "assets/gem/models/item/gem.json",
            r#"{"parent": "minecraft:item/generated", "textures": {"layer0": "gem:item/gem"},
                    "overrides": [{"predicate": {"minecraft:trim_type": 0.1}, "model": "gem:item/gem_glowing"}]}"#,
        ),
        // A look the gem's model switches to, not an item of its own.
        (
            "assets/gem/models/item/gem_glowing.json",
            r#"{"parent": "gem:item/gem"}"#,
        ),
        (
            "assets/gem/models/item/gem_block.json",
            r#"{"parent": "gem:block/gem_block"}"#,
        ),
        ("assets/gem/textures/item/gem.png", "png"),
        ("assets/gem/lang/en_us.json", r#"{"item.gem.gem": "Gem"}"#),
        (
            "data/gem/recipe/gem_block.json",
            r####"{"type": "minecraft:crafting_shaped", "pattern": ["###", "###", "###"],
                    "key": {"#": {"item": "gem:gem"}}, "result": {"id": "gem:gem_block", "count": 1}}"####,
        ),
        (
            "data/gem/recipe/infuse.json",
            r#"{"type": "gem:infuse", "ingredient": {"item": "gem:gem"}}"#,
        ),
        (
            "data/gem/loot_table/blocks/gem_block.json",
            r#"{"type": "minecraft:block", "pools": []}"#,
        ),
        (
            "data/minecraft/tags/block/mineable/pickaxe.json",
            r#"{"values": ["gem:gem_block"]}"#,
        ),
        ("data/c/tags/item/gems.json", r#"{"values": ["gem:gem"]}"#),
        (
            "data/gem/lithostitched/worldgen_modifier/houses.json",
            r#"{"type": "lithostitched:add_template_pool_elements",
                    "template_pools": "minecraft:village/plains/houses",
                    "elements": [{"weight": 2, "element": {"element_type": "minecraft:single_pool_element",
                    "location": "gem:hut", "projection": "rigid",
                    "processors": {"processors": [{"processor_type": "lithostitched:block_swap"}]}}}]}"#,
        ),
        (
            "data/minecraft/tags/worldgen/biome/has_structure/village_plains.json",
            r#"{"replace": true, "values": []}"#,
        ),
        // What the game would refuse: vanilla skips these files alone.
        ("assets/gem/lang/ry_UA.json", r#"{"item.gem.gem": "Gem"}"#),
        ("data/gem/tags/item/empty.json", ""),
        (
            "assets/gem/lang/de_de.json",
            "\u{feff}{\"item.gem.gem\": \"Juwel\"}",
        ),
    ];
    write_entries(&jar, files);

    let info = crate::jar::read(&jar).unwrap();
    assert_eq!(
        (info.mod_id.as_str(), info.license.as_str()),
        ("gem", "MIT")
    );
    assert_eq!(info.census.classes, 1);
    let out = dir.join("work/mods/gem");
    let report = carry(
        &jar,
        &info,
        &out,
        None,
        &|_| true,
        &STANDALONE,
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(report.copied, 16);
    let unreadable: Vec<&str> = report.unreadable.keys().map(String::as_str).collect();
    assert_eq!(
        unreadable,
        [
            "assets/gem/lang/ry_UA.json",
            "data/gem/tags/item/empty.json"
        ]
    );
    assert_eq!(report.outside.len(), 2);
    // A vanilla tag that replaces is kept as it is: the game honours it.
    let replacing: Value = serde_json::from_slice(
        &fs::read(
            out.join("carry/data/minecraft/tags/worldgen/biome/has_structure/village_plains.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(replacing, json!({"replace": true, "values": []}));
    assert!(!out.join("carry/data/gem/tags/item/empty.json").exists());
    // A byte-order mark is dropped, the file kept.
    assert_eq!(
        fs::read(out.join("carry/assets/gem/lang/de_de.json")).unwrap()[0],
        b'{'
    );
    assert_eq!((report.recipes_upgraded, report.recipes_kept.len()), (1, 1));
    assert_eq!(report.item_definitions_added, 2);
    assert_eq!(report.blocks["gem_door"], "minecraft:oak_door");
    assert_eq!(report.blocks["gem_block"], "minecraft:stone");
    assert_eq!(
        report.blocks_unknown.keys().collect::<Vec<_>>(),
        ["gem_core"]
    );
    assert_eq!(report.items, 1);
    let carried = out.join("carry");
    assert!(!carried.join("com").exists());
    let recipe: Value =
        serde_json::from_slice(&fs::read(carried.join("data/gem/recipe/gem_block.json")).unwrap())
            .unwrap();
    assert_eq!(recipe["key"]["#"], "gem:gem");
    // A lithostitched pool addition, as a file the game merges, upgraded
    // as the mod's own pools are.
    let added: Value = serde_json::from_slice(
        &fs::read(carried.join("data/gem/worldgen/template_pool/horizon_added/houses.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        added["horizon:add_to"],
        json!(["minecraft:village/plains/houses"])
    );
    assert_eq!(
        added["elements"][0]["element"]["processors"],
        json!({"processors": []})
    );
    assert_eq!(
        report.worldgen_types.added_to["minecraft:village/plains/houses"],
        1
    );

    // Horizon's own reader accepts it: blocks and items declared, files fenced.
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    let blocks: Vec<&str> = content.blocks.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(blocks, ["gem:gem_block", "gem:gem_door"]);
    assert_eq!(content.items.len(), 1);
    assert_eq!(content.items[0].id, "gem:gem");
    fs::remove_dir_all(&dir).unwrap();
}

/// A loot table naming an item the carry left out stays outside, wherever it names it;
/// tables with only declared items, vanilla's items or tags are carried.
#[test]
fn loot_tables_naming_an_undeclared_item_stay_outside() {
    let dir = temp_dir("loot-unregistered");
    let jar = dir.join("loot.jar");
    let entry = |name: &str, more: &str| {
        String::from(
            r#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:alternatives", "children": [{"type": "minecraft:item", "name": "NAME"MORE}]}]}]}"#
        )
        .replace("NAME", name)
        .replace("MORE", more)
    };
    let tool = |items: &str| {
        String::from(
            r#", "conditions": [{"condition": "minecraft:match_tool", "predicate": {"items": ITEMS}}]"#
        )
        .replace("ITEMS", items)
    };
    let set = r#", "functions": [{"function": "minecraft:set_item", "item": "example:ghost"}]"#;
    // Custom data is the mod's own: an `items` in it isn't a predicate's.
    let data = r#", "functions": [{"function": "minecraft:set_components", "components": {"minecraft:custom_data": {"items": "example:ghost"}}}, {"function": "minecraft:set_custom_data", "tag": {"items": "example:ghost"}}]"#;
    let tables = [
        ("dust", entry("example:dust", ""), true),
        ("dirt", entry("minecraft:dirt", ""), true),
        (
            "tagged",
            entry("example:dust", &tool("\"#example:ghost\"")),
            true,
        ),
        ("folder", entry("example:materials/dust", ""), true),
        ("data", entry("example:dust", data), true),
        ("ghost", entry("example:ghost", ""), false),
        ("nested/set", entry("example:dust", set), false),
        (
            "tool",
            entry("example:dust", &tool("\"example:ghost\"")),
            false,
        ),
        (
            "tools",
            entry("example:dust", &tool("[\"example:ghost\"]")),
            false,
        ),
    ]
    .map(|(name, table, kept)| {
        (
            format!("data/example/loot_table/blocks/{name}.json"),
            table,
            kept,
        )
    });
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let mut files = vec![
        ("assets/example/models/item/dust.json", model),
        ("assets/example/models/item/materials/dust.json", model),
    ];
    files.extend(
        tables
            .iter()
            .map(|(name, table, _)| (name.as_str(), table.as_bytes())),
    );
    write_jar(&jar, &files);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    for (name, _, kept) in &tables {
        assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
        assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
        assert_eq!(
            report.loot_tables_unregistered.contains(name),
            !kept,
            "{name}"
        );
    }
    assert!(report.recipes_unregistered.is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

/// A recipe making one of the mod's own liquids isn't one for an item it left out; one making an
/// undeclared item is, whatever else it makes.
#[test]
fn a_recipe_making_a_liquid_is_carried() {
    let dir = temp_dir("liquid-recipe");
    let jar = dir.join("liquid.jar");
    let recipe = |results: &str| {
        format!(
            r#"{{"type": "other:mixing", "ingredients": [{{"item": "example:dust"}}], "results": {results}}}"#
        )
    };
    let gas = recipe(r#"[{"amount": 250, "id": "example:gas"}]"#);
    let both = recipe(r#"[{"amount": 250, "id": "example:gas"}, {"id": "example:dust"}]"#);
    let ghost = recipe(r#"[{"amount": 250, "id": "example:gas"}, {"id": "example:ghost"}]"#);
    // The same id as a liquid and as an item the mod didn't declare.
    let bucket =
        recipe(r#"[{"amount": 250, "id": "example:gas"}, {"count": 1, "id": "example:gas"}]"#);
    // An item's name with an amount is an item still: a liquid has an `id`.
    let item = recipe(r#"[{"amount": 1, "item": "example:ghost"}]"#);
    // A type of the mod's own with a time: a machine only makes items, so the recipe stays one.
    let boil = r#"{"type": "example:boiling", "ingredient": {"item": "example:dust"}, "time": 100, "result": {"amount": 250, "id": "example:gas"}}"#;
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/models/item/dust.json", model),
            ("data/example/recipe/boil.json", boil.as_bytes()),
            ("data/example/recipe/bucket.json", bucket.as_bytes()),
            ("data/example/recipe/gas.json", gas.as_bytes()),
            ("data/example/recipe/both.json", both.as_bytes()),
            ("data/example/recipe/ghost.json", ghost.as_bytes()),
            ("data/example/recipe/item.json", item.as_bytes()),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    assert_eq!((report.machines, report.machine_recipes), (0, 0));
    assert!(report.recipes_kept.contains(&"boil.json".to_owned()));
    assert!(out.join("carry/data/example/recipe/boil.json").exists());
    assert_eq!(
        report.recipes_unregistered,
        ["bucket", "ghost", "item"].map(|name| format!("data/example/recipe/{name}.json"))
    );
    assert!(out.join("carry/data/example/recipe/gas.json").exists());
    assert!(out.join("carry/data/example/recipe/both.json").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// A table naming one of the mod's own tables that isn't carried (moved out, unreadable or
/// not in the jar) goes out too, however long the chain; one naming a carried table, or
/// another namespace's, stays.
#[test]
fn loot_tables_naming_a_table_not_carried_stay_outside() {
    let dir = temp_dir("loot-nested");
    let jar = dir.join("nested.jar");
    let table = |entry: &str| {
        format!(r#"{{"type": "minecraft:chest", "pools": [{{"rolls": 1, "entries": [{entry}]}}]}}"#)
    };
    let nests = |value: &str| {
        table(&format!(
            r#"{{"type": "minecraft:loot_table", "value": {value}}}"#
        ))
    };
    let dust = |function: &str| {
        table(&format!(
            r#"{{"type": "minecraft:item", "name": "example:dust", "functions": [{function}]}}"#
        ))
    };
    let tables = [
        ("bad", table(r#"{"type": "minecraft:item", "name": "example:ghost"}"#), false),
        ("good", dust(""), true),
        // The names run against the chain, so no walk order moves it in one pass.
        ("a_third", nests(r#""example:chests/b_second""#), false),
        ("b_second", nests(r#""example:chests/c_first""#), false),
        ("c_first", nests(r#""example:bad""#), false),
        ("list", nests(r#"["example:good", "example:bad"]"#), false),
        ("inline", nests(&nests(r#""example:bad""#)), false),
        (
            "container",
            dust(r#"{"type": "minecraft:set_loot_table", "loot_table_id": "example:bad"}"#),
            false,
        ),
        ("nests_broken", nests(r#""example:broken""#), false),
        ("nests_absent", nests(r#""example:absent""#), false),
        ("nests_good", nests(r#""example:good""#), true),
        ("nests_vanilla", nests(r#""minecraft:chests/simple_dungeon""#), true),
        ("cycle", nests(r#""example:chests/cycle""#), true),
        (
            "data",
            dust(r#"{"function": "minecraft:set_custom_data", "tag": {"type": "minecraft:loot_table", "value": "example:bad"}}"#),
            true,
        ),
    ]
    .map(|(name, table, kept)| {
        let folder = if ["bad", "good"].contains(&name) { "" } else { "chests/" };
        (format!("data/example/loot_table/{folder}{name}.json"), table, kept)
    });
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let mut files = vec![
        ("assets/example/models/item/dust.json", model),
        ("data/example/loot_table/broken.json", b"{"),
    ];
    files.extend(
        tables
            .iter()
            .map(|(name, table, _)| (name.as_str(), table.as_bytes())),
    );
    write_jar(&jar, &files);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    for (name, _, kept) in &tables {
        assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
        assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
        assert_eq!(
            report.loot_tables_unregistered.contains(name),
            !kept,
            "{name}"
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A recipe or loot table naming one of the mod's own data components (a content mod declares
/// none) is moved out like one naming an undeclared item: the game refuses the whole pack for
/// it. Vanilla components and another namespace's stay.
#[test]
fn own_data_components_move_out() {
    let dir = temp_dir("own-components");
    let jar = dir.join("own-components.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let files: [(&str, &[u8], bool); 9] = [
        (
            "data/example/recipe/filled.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"example:contents": {"amount": 250}}}}"#,
            false,
        ),
        (
            "data/example/recipe/emptied.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "example:bottle", "components": {"!example:contents": {}}}], "result": {"id": "minecraft:glass_bottle"}}"#,
            false,
        ),
        (
            "data/example/recipe/named.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"minecraft:custom_name": "'Bottle'"}}}"#,
            true,
        ),
        (
            "data/example/recipe/plain.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle"}}"#,
            true,
        ),
        (
            "data/example/loot_table/blocks/filled.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle", "functions": [{"function": "minecraft:set_components", "components": {"example:contents": {"amount": 1}}}]}]}]}"#,
            false,
        ),
        (
            "data/example/recipe/tagged.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"minecraft:custom_data": {"components": {"example:contents": 1}}}}}"#,
            true,
        ),
        (
            "data/example/loot_table/blocks/tagged.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle", "functions": [{"function": "minecraft:set_custom_data", "tag": {"components": {"example:contents": 1}}}]}]}]}"#,
            true,
        ),
        (
            "data/example/loot_table/blocks/sheared.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "conditions": [{"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"components": {"example:contents": {}}}}], "entries": [{"type": "minecraft:item", "name": "example:bottle"}]}]}"#,
            false,
        ),
        (
            "data/example/loot_table/blocks/plain.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle"}]}]}"#,
            true,
        ),
    ];
    let mut all = vec![("assets/example/models/item/bottle.json", model)];
    all.extend(files.iter().map(|(name, bytes, _)| (*name, *bytes)));
    write_jar(&jar, &all);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    for (name, _, kept) in &files {
        assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
        assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
        let rel = name.to_string();
        let moved = report.recipes_unregistered.contains(&rel)
            || report.loot_tables_unregistered.contains(&rel);
        assert_eq!(moved, !kept, "{name}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A jar version the game can't read (none at all, as a NeoForge `${file.jarVersion}` with no
/// `Implementation-Version` gives, or one that isn't semver) is written so the game's manifest
/// reader takes the carried mod, keeping the jar's text; a readable one is kept as it is.
#[test]
fn a_jar_version_the_game_cant_read_is_made_readable() {
    let dir = temp_dir("jar-version");
    let jar = dir.join("version.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(&jar, &[("assets/example/models/item/dust.json", model)]);
    for (version, written) in [
        ("", "0.0.0"),
        ("0.22.0A02-1.21.1", "0.22.0+0-22-0A02-1-21-1"),
        ("1.21.1-1.4.2", "1.21.1-1.4.2"),
        ("2.0", "2.0"),
        ("99999999999999999999.0", "0.0.0+99999999999999999999-0"),
    ] {
        let info = JarInfo {
            version: version.into(),
            ..example_jar()
        };
        let out = dir.join(format!("out-{written}"));
        carry(
            &jar,
            &info,
            &out,
            None,
            &|_| true,
            &STANDALONE,
            &BTreeMap::new(),
        )
        .unwrap();
        let text = fs::read_to_string(out.join("carry/horizon-mod.toml")).unwrap();
        let manifest = horizon_mod_package::Manifest::parse(&text);
        assert!(manifest.is_ok(), "{version:?}: {manifest:?}");
        assert_eq!(manifest.unwrap().version, written, "{version:?}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A mod's own processing recipes become machine declarations the content
/// loader reads, grouped by recipe type; another mod's type stays out, and a
/// recipe the game would refuse (an undeclared result) leaves its machine out.
#[test]
fn machine_recipes_become_machine_declarations() {
    let dir = temp_dir("machines");
    let jar = dir.join("machines.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/models/item/crusher.json", model),
            ("assets/example/models/item/dust.json", model),
            (
                "assets/example/blockstates/crusher.json",
                br#"{"variants": {"": {"model": "example:block/crusher"}}}"#,
            ),
            (
                "data/example/recipe/crushing/iron.json",
                br#"{"type": "example:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:dust", "count": 2}, "processing_time": 100, "energy": 20}"#,
            ),
            (
                "data/example/recipe/crushing/gold.json",
                br#"{"type": "example:crushing", "ingredients": [{"tag": "c:raw_materials"}], "result": {"item": "example:dust"}, "processing_time": 60}"#,
            ),
            (
                "data/example/recipe/crushing/ghost.json",
                br#"{"type": "example:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:ghost"}, "processing_time": 10}"#,
            ),
            (
                "data/example/recipe/from_ghost.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "example:ghost"}], "result": {"id": "example:dust"}}"#,
            ),
            (
                "data/example/recipe/shaped_ghost.json",
                br##"{"type": "minecraft:crafting_shaped", "pattern": ["#"], "key": {"#": {"item": "example:ghost"}}, "result": {"id": "example:dust"}}"##,
            ),
            (
                "data/example/recipe/other.json",
                br#"{"type": "other:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:dust"}, "time": 10}"#,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    assert_eq!((report.machines, report.machine_recipes), (1, 2));
    assert_eq!(
        report.recipes_unregistered,
        [
            "data/example/recipe/crushing/ghost.json",
            "data/example/recipe/from_ghost.json",
            "data/example/recipe/shaped_ghost.json",
        ]
    );
    // Converted machine recipes are no longer reported as kept unknown types.
    assert!(
        !report
            .recipes_kept
            .iter()
            .any(|f| f == "crushing/iron.json" || f == "crushing/gold.json")
    );
    assert!(report.recipes_kept.iter().any(|f| f == "other.json"));
    let machine: Value = serde_json::from_slice(
        &fs::read(out.join("carry/data/example/horizon/machine/crushing.json")).unwrap(),
    )
    .unwrap();
    let recipes = machine["recipes"].as_array().unwrap();
    assert_eq!(recipes.len(), 2);
    assert_eq!(recipes[0]["inputs"], json!(["example:dust"]));
    assert_eq!(recipes[0]["time"], 100);
    assert_eq!(recipes[0]["energy"], 20);
    assert_eq!(
        recipes[1]["outputs"],
        json!([{"id": "example:dust", "count": 1}])
    );
    // The content loader reads it as a machine.
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    assert_eq!(content.machines.len(), 1);
    assert_eq!(content.machines[0].id, "example:crushing");
    fs::remove_dir_all(&dir).unwrap();
}

/// Without the oracle every item is a stick: the ones the vanilla armour tags name (directly
/// or through the mod's own tag) are worn in their slot, one to a stack.
#[test]
fn armour_the_vanilla_armour_tags_name_is_worn_in_its_slot() {
    let dir = temp_dir("armor");
    let jar = dir.join("armor.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/models/item/hat.json", model),
            ("assets/example/models/item/robe.json", model),
            ("assets/example/models/item/gem.json", model),
            (
                "data/minecraft/tags/item/head_armor.json",
                br#"{"values": ["example:hat"]}"#,
            ),
            (
                "data/minecraft/tags/item/chest_armor.json",
                br##"{"values": ["#example:armors/chest"]}"##,
            ),
            (
                "data/example/tags/item/armors/chest.json",
                br#"{"values": [{"id": "example:robe", "required": false}]}"#,
            ),
        ],
    );
    let out = dir.join("work/mods/example");
    carry_alone(&jar, &out).unwrap();
    let decl = |m: &str| -> Value {
        let f = out.join(format!("carry/data/example/horizon/item/{m}.json"));
        serde_json::from_slice(&fs::read(f).unwrap()).unwrap()
    };
    let worn = |slot: &str| {
        json!({"template": "minecraft:stick", "max_stack_size": 1,
            "components": {"minecraft:equippable": {"slot": slot}}})
    };
    let (hat, robe, gem) = (decl("hat"), decl("robe"), decl("gem"));
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(hat, worn("head"));
    assert_eq!(robe, worn("chest"));
    assert_eq!(gem, json!({"template": "minecraft:stick"}));
}

/// A mod shipping its files under other names than its id: the
/// namespaces its own files name are its, compat files for other mods
/// and a pack mod's namespace stay outside.
#[test]
fn claims_the_namespaces_its_files_name() {
    let dir = temp_dir("port-pack-ns");
    let jar = dir.join("towers-1.0.jar");
    let files: &[(&str, &str)] = &[
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"towers\"\nversion = \"1.0\"\n",
        ),
        // Its tag addition names its structure; the structure names its pool.
        (
            "data/minecraft/tags/worldgen/structure/village.json",
            r#"{"values": ["towers_wg:tower"]}"#,
        ),
        (
            "data/towers_wg/worldgen/structure/tower.json",
            r#"{"type": "minecraft:jigsaw", "start_pool": "kaisyn:tower/start"}"#,
        ),
        ("data/kaisyn/structure/tower.nbt", "nbt"),
        (
            "data/towers_wg/tags/worldgen/biome/has_tower.json",
            r#"{"replace": true, "values": ["minecraft:plains"]}"#,
        ),
        (
            "assets/kaisyn/blockstates/brick.json",
            r#"{"variants": {}}"#,
        ),
        // Compat for a mod outside the pack, named by nothing of its own.
        ("data/wares/loot_table/crate.json", r#"{"pools": []}"#),
        // Tags for a mod outside the pack, named by its own model: no claim.
        (
            "data/create/tags/block/brittle.json",
            r#"{"values": ["kaisyn:brick"]}"#,
        ),
        (
            "assets/kaisyn/models/block/brick.json",
            r#"{"parent": "create:block/casing"}"#,
        ),
        // A pack mod's config naming the mod's sets, and a loader's file.
        (
            "data/cristel/config/towers.json",
            r#"{"sets": ["towers_wg:towns"]}"#,
        ),
        (
            "data/neoforge/loot_modifiers/global.json",
            r#"{"entries": ["towers_wg:x"]}"#,
        ),
    ];
    write_entries(&jar, files);
    let info = crate::jar::read(&jar).unwrap();
    let out = dir.join("work/mods/towers");
    let pack = Pack {
        loaded: &|_| true,
        mods: &|m| m == "cristel",
    };
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    assert_eq!(report.namespaces, ["kaisyn", "towers_wg"]);
    assert_eq!(report.worldgen, 2);
    assert_eq!(
        report.outside,
        [
            "data/wares/loot_table/crate.json",
            "data/create/tags/block/brittle.json",
            "data/cristel/config/towers.json",
            "data/neoforge/loot_modifiers/global.json",
        ]
    );
    // No block is declared from another namespace's blockstate.
    assert!(report.blocks.is_empty());
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    assert_eq!(package.manifest.namespaces, ["kaisyn", "towers_wg"]);
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    assert!(
        content
            .files
            .contains(&"data/kaisyn/structure/tower.nbt".to_owned())
    );
    assert!(content.blocks.is_empty());
    // Its own tag that replaces is the same tag added to.
    let tag: Value = serde_json::from_slice(
        &fs::read(carried.join("data/towers_wg/tags/worldgen/biome/has_tower.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(tag, json!({"values": ["minecraft:plains"]}));
    fs::remove_dir_all(&dir).unwrap();
}
