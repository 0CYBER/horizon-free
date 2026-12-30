/// A mod's recipe for its own item, kept in vanilla's namespace or another mod's, is carried under
/// the mod's id. One for another's item stays outside, as does one whose name the mod already has.
/// A recipe whose conditions fail isn't carried.
#[test]
fn a_recipe_kept_in_another_namespace_is_carried_under_the_mods_own() {
    let dir = temp_dir("foreign-recipe");
    let jar = dir.join("foreign.jar");
    let recipe = |result: &str, more: &str| {
        format!(
            r#"{{"type": "minecraft:crafting_shapeless", "ingredients": [{{"item": "minecraft:dirt"}}], "result": {{"id": "{result}", "count": 1}}{more}}}"#
        )
    };
    let own = recipe("example:dust", "");
    let two = recipe("example:dust", r#", "group": "two""#);
    let stick = recipe("minecraft:stick", "");
    let off = recipe(
        "example:dust",
        r#", "neoforge:conditions": [{"type": "neoforge:false"}]"#,
    );
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/models/item/dust.json", model),
            ("data/minecraft/recipe/a/dust.json", own.as_bytes()),
            ("data/other/recipe/dust_2.json", own.as_bytes()),
            ("data/other/recipe/a/dust.json", two.as_bytes()),
            ("data/minecraft/recipe/stick.json", stick.as_bytes()),
            ("data/example/recipe/taken.json", own.as_bytes()),
            ("data/other/recipe/taken.json", two.as_bytes()),
            ("data/other/recipe/off.json", off.as_bytes()),
            ("data/other/tags/block/brittle.json", br#"{"values": []}"#),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let moved: Vec<_> = report.recipes_moved.iter().collect();
    let own = |path: &str| format!("data/example/recipe/{path}.json");
    assert_eq!(
        moved,
        [
            (
                &"data/minecraft/recipe/a/dust.json".to_owned(),
                &own("a/dust")
            ),
            (&"data/other/recipe/dust_2.json".to_owned(), &own("dust_2")),
        ]
    );
    for path in ["a/dust", "dust_2", "taken"] {
        let text = fs::read_to_string(out.join("carry").join(own(path))).unwrap();
        assert!(!text.contains("two"), "{path}");
    }
    assert!(!out.join("carry").join(own("off")).exists());
    assert_eq!(
        report.outside,
        [
            "data/other/recipe/a/dust.json",
            "data/minecraft/recipe/stick.json",
            "data/other/recipe/taken.json",
            "data/other/recipe/off.json",
            "data/other/tags/block/brittle.json",
        ]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// A moved recipe has to be readable under its new name and may not take the place of one of the mod's
/// own, also when that one comes from a 1.20 folder; and the report names it once.
#[test]
fn a_moved_recipe_is_checked_under_its_new_name() {
    for own_first in [true, false] {
        check_moved_recipes(own_first);
    }
}

fn check_moved_recipes(own_first: bool) {
    let dir = temp_dir("foreign-recipe-checked");
    let jar = dir.join("foreign.jar");
    let recipe = |result: &str, group: &str| {
        format!(
            r#"{{"type": "minecraft:crafting_shapeless", "group": "{group}", "ingredients": [{{"item": "minecraft:dirt"}}], "result": {{"item": "{result}", "count": 1}}}}"#
        )
    };
    let (own, other) = (
        recipe("example:dust", "own"),
        recipe("example:dust", "other"),
    );
    let ghost = recipe("example:ghost", "other");
    let marked = format!("\u{feff}{other}");
    let commented = format!("// dust from dirt\n{other}");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let mut files = vec![
        ("assets/example/models/item/dust.json", model),
        ("data/example/recipes/dust.json", own.as_bytes()),
        ("data/minecraft/recipes/dust.json", other.as_bytes()),
        ("data/minecraft/recipes/BadName.json", other.as_bytes()),
        ("data/minecraft/recipes/ghost.json", ghost.as_bytes()),
        ("data/minecraft/recipes/marked.json", marked.as_bytes()),
        (
            "data/minecraft/recipes/commented.json",
            commented.as_bytes(),
        ),
    ];
    if !own_first {
        files.reverse();
    }
    write_jar(&jar, &files);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let carried = out.join("carry/data/example/recipe");
    let read = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(carried.join(file)).unwrap()).unwrap()
    };
    assert_eq!(read("dust.json")["group"], "own", "own first: {own_first}");
    for file in ["marked.json", "commented.json"] {
        assert_eq!(read(file)["group"], "other", "{file}");
    }
    assert!(!carried.join("BadName.json").exists());
    assert_eq!(
        report.unreadable.keys().collect::<Vec<_>>(),
        ["data/minecraft/recipe/BadName.json"]
    );
    for file in ["BadName.json", "dust.json"] {
        let file = format!("data/minecraft/recipe/{file}");
        assert!(out.join("outside").join(&file).exists(), "{file}");
        assert!(report.outside.contains(&file), "{file}");
    }
    assert_eq!(
        report.recipes_unregistered,
        ["data/example/recipe/ghost.json"]
    );
    assert_eq!(
        report.recipes_moved.keys().collect::<Vec<_>>(),
        [
            "data/minecraft/recipe/commented.json",
            "data/minecraft/recipe/marked.json",
        ]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// A biome modifier that names its biomes by the loader's convention tags
/// (`#c:is_overworld`) brings those tags along, as a structure does: the
/// game has no loader to supply them and skips a modifier whose tag it
/// doesn't know, so the mod's ores never generate.
#[test]
fn biome_modifiers_bring_the_convention_tags_they_name() {
    let dir = temp_dir("modifier-conventions");
    let jar = dir.join("ores.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/neoforge/biome_modifier/tin.json",
                br##"{"type": "neoforge:add_features", "biomes": "#c:is_overworld",
                        "features": "example:tin_ore", "step": "underground_ores"}"##,
            ),
            (
                "data/example/forge/biome_modifier/nether_tin.json",
                br##"{"type": "forge:add_features", "biomes": "#c:is_nether",
                        "features": "example:nether_tin_ore", "step": "underground_ores"}"##,
            ),
        ],
    );
    let biomes = BTreeMap::from([
        (
            "is_overworld".to_owned(),
            json!({"values": ["minecraft:plains"]}),
        ),
        (
            "is_nether".to_owned(),
            json!({"values": ["minecraft:nether_wastes"]}),
        ),
        (
            "is_end".to_owned(),
            json!({"values": ["minecraft:the_end"]}),
        ),
    ]);
    let conventions = BTreeMap::from([("worldgen/biome".to_owned(), biomes)]);
    let info = example_jar();
    let out = dir.join("out");
    let report = carry(
        &jar,
        &info,
        &out,
        None,
        &|_| true,
        &STANDALONE,
        &conventions,
    )
    .unwrap();
    let tags = out.join("carry/data/c/tags/worldgen/biome");
    let tag = |t: &str| -> Value {
        serde_json::from_slice(&fs::read(tags.join(format!("{t}.json"))).unwrap()).unwrap()
    };
    assert_eq!(tag("is_overworld"), json!({"values": ["minecraft:plains"]}));
    assert_eq!(
        tag("is_nether"),
        json!({"values": ["minecraft:nether_wastes"]})
    );
    assert!(!tags.join("is_end.json").exists());
    assert_eq!(report.convention_biome_tags, 2);
    fs::remove_dir_all(&dir).unwrap();
}

/// Recipes, and the mod's own item tags, that name the loader's own convention item tags
/// (`#c:dusts/redstone`, whose members are vanilla's) bring them along with the tags they
/// include, since the game has no loader to supply them; a tag the mod holds itself gets the
/// loader's members added, as NeoForge merges them, unless it replaces. Renamed vanilla ids
/// are 26.3's.
#[test]
fn recipes_bring_the_loader_convention_item_tags_they_name() {
    let dir = temp_dir("item-conventions");
    let jar = dir.join("machines.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/recipe/press.json",
                br##"{"type": "minecraft:crafting_shapeless", "ingredients": ["#c:dusts",
                        "#c:ingots/copper", "#c:chains", "#c:gems/diamond", "#c:rods/wooden",
                        "#c:conductive"], "result": {"id": "example:press"}}"##,
            ),
            (
                "data/c/tags/item/conductive.json",
                br##"{"values": ["example:wire", "#c:nuggets/copper"]}"##,
            ),
            (
                "data/c/tags/item/ingots/copper.json",
                br##"{"values": ["example:copper_ingot"]}"##,
            ),
            (
                "data/c/tags/item/gems/diamond.json",
                br##"{"replace": true, "values": ["example:diamond"]}"##,
            ),
            (
                "data/c/tags/item/rods/wooden.json",
                br##"["example:stick"]"##,
            ),
        ],
    );
    let items = BTreeMap::from([
        (
            "dusts".to_owned(),
            json!({"values": ["#c:dusts/redstone", "#c:dusts/glowstone"]}),
        ),
        (
            "dusts/redstone".to_owned(),
            json!({"values": ["minecraft:redstone"]}),
        ),
        (
            "dusts/glowstone".to_owned(),
            json!({"values": ["minecraft:glowstone_dust"]}),
        ),
        (
            "ingots/copper".to_owned(),
            json!({"values": ["minecraft:copper_ingot"]}),
        ),
        ("chains".to_owned(), json!({"values": ["minecraft:chain"]})),
        (
            "rods/wooden".to_owned(),
            json!({"values": ["minecraft:stick"]}),
        ),
        (
            "gems/diamond".to_owned(),
            json!({"values": ["minecraft:diamond"]}),
        ),
        (
            "storage_blocks/redstone".to_owned(),
            json!({"values": ["minecraft:redstone_block"]}),
        ),
        (
            "nuggets".to_owned(),
            json!({"values": ["#c:nuggets/copper"]}),
        ),
        (
            "nuggets/copper".to_owned(),
            json!({"values": ["minecraft:copper_nugget"]}),
        ),
    ]);
    let conventions = BTreeMap::from([("item".to_owned(), items)]);
    let info = example_jar();
    let out = dir.join("out");
    let report = carry(
        &jar,
        &info,
        &out,
        None,
        &|_| true,
        &STANDALONE,
        &conventions,
    )
    .unwrap();
    let tags = out.join("carry/data/c/tags/item");
    let tag = |t: &str| -> Value {
        serde_json::from_slice(&fs::read(tags.join(format!("{t}.json"))).unwrap()).unwrap()
    };
    assert_eq!(
        tag("dusts"),
        json!({"values": ["#c:dusts/redstone", "#c:dusts/glowstone"]})
    );
    assert_eq!(
        tag("dusts/redstone"),
        json!({"values": ["minecraft:redstone"]})
    );
    assert_eq!(
        tag("dusts/glowstone"),
        json!({"values": ["minecraft:glowstone_dust"]})
    );
    assert_eq!(
        tag("ingots/copper"),
        json!({"values": ["example:copper_ingot", "minecraft:copper_ingot"]}),
        "the mod's own members, then the loader's"
    );
    assert_eq!(tag("chains"), json!({"values": ["minecraft:iron_chain"]}));
    assert_eq!(
        fs::read(tags.join("rods/wooden.json")).unwrap(),
        br##"["example:stick"]"##,
        "a file that isn't a tag object is the mod's as shipped"
    );
    assert_eq!(
        tag("gems/diamond"),
        json!({"replace": true, "values": ["example:diamond"]}),
        "a replacing tag is the mod's alone"
    );
    assert_eq!(
        tag("nuggets/copper"),
        json!({"values": ["minecraft:copper_nugget"]}),
        "included by the mod's own c:conductive"
    );
    assert!(
        !tags.join("storage_blocks/redstone.json").exists(),
        "named by no recipe"
    );
    assert!(
        !tags.join("nuggets.json").exists(),
        "named by no recipe or tag"
    );
    assert_eq!(report.convention_item_tags, 6);
    fs::remove_dir_all(&dir).unwrap();
}

/// Overrides make looks of the mod's own models only, and never of an item it registers.
#[test]
fn override_targets_lose_their_definition_only_when_they_are_looks() {
    let dir = temp_dir("port-pack-looks");
    let jar = dir.join("gem-1.0.jar");
    write_entries(
        &jar,
        &[
            ("META-INF/neoforge.mods.toml", GEM_MANIFEST),
            (
                "assets/gem/models/item/gem.json",
                r#"{"overrides": [{"model": "gem:item/look"}, {"model": "gem:item/shard"},
                    {"model": "minecraft:item/vanilla_named"}, {"model": "item/unqualified"},
                    {"model": "other:item/foreign"}]}"#,
            ),
            ("assets/gem/models/item/look.json", "{}"),
            ("assets/gem/models/item/shard.json", "{}"),
            ("assets/gem/models/item/vanilla_named.json", "{}"),
            ("assets/gem/models/item/unqualified.json", "{}"),
            ("assets/gem/models/item/foreign.json", "{}"),
            (
                "assets/gem/models/item/left.json",
                r#"{"overrides": [{"model": "gem:item/right"}]}"#,
            ),
            (
                "assets/gem/models/item/right.json",
                r#"{"overrides": [{"model": "gem:item/left"}]}"#,
            ),
        ],
    );
    let info = crate::jar::read(&jar).unwrap();
    let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {
        "gem:shard": {"class": "net.minecraft.world.item.Item", "max_stack_size": 64, "rarity": "common"}}}))
    .unwrap();
    let defined = |out: &Path, m: &str| {
        out.join(format!("carry/assets/gem/items/{m}.json"))
            .exists()
    };
    let out = dir.join("with-facts");
    carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &STANDALONE,
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(!defined(&out, "look"));
    for m in [
        "gem",
        "shard",
        "vanilla_named",
        "unqualified",
        "foreign",
        "left",
        "right",
    ] {
        assert!(defined(&out, m), "{m}");
    }
    let out = dir.join("no-facts");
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
    assert!(!defined(&out, "look"));
    assert!(!defined(&out, "shard"));
    assert!(defined(&out, "left") && defined(&out, "right"));
    fs::remove_dir_all(&dir).unwrap();
}

/// A recipe left in 1.20's `recipes/` folder is carried under 1.21's name, but not where the
/// oracle ran the mod and the real game never read it.
#[test]
fn a_recipe_in_the_old_folder_is_left_out_when_the_oracle_never_loaded_it() {
    let dir = temp_dir("old-recipe-folder");
    let jar = dir.join("bench.jar");
    let recipe = br##"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "minecraft:stick"}], "result": {"id": "minecraft:stone", "count": 1}}"##;
    write_jar(&jar, &[("data/example/recipes/saw.json", recipe)]);
    let info = example_jar();
    let carried = |facts: Option<Value>| {
        let facts: Option<Facts> = facts.map(|f| serde_json::from_value(f).unwrap());
        let out = dir.join("out");
        let conventions = BTreeMap::new();
        let report = carry(
            &jar,
            &info,
            &out,
            facts.as_ref(),
            &|_| true,
            &STANDALONE,
            &conventions,
        );
        let kept = out.join("carry/data/example/recipe/saw.json").exists();
        assert_eq!(report.unwrap().recipes_off.is_empty(), kept);
        kept
    };
    assert!(carried(None));
    // The namespace may have recipes only, with no block or item of its own.
    let facts = |namespace: &str, recipes: Value| json!({"namespaces": [namespace], "blocks": {}, "items": {}, "recipes": recipes});
    assert!(!carried(Some(facts("example", json!({})))));
    assert!(!carried(Some(facts("example", json!({"other:saw": {}})))));
    assert!(carried(Some(facts("example", json!({"example:saw": {}})))));
    // Facts of another mod, and facts that don't list recipes, say nothing about this one.
    assert!(carried(Some(facts("other", json!({})))));
    assert!(carried(Some(
        json!({"namespaces": ["example"], "blocks": {}, "items": {}})
    )));
    fs::remove_dir_all(&dir).unwrap();
}

/// 26.3's NeoForge has one `condition` in a global loot modifier, where 1.21.1 had a
/// `conditions` list, and the game leaves a file with the list out.
#[test]
fn loot_modifiers_get_one_condition() {
    let dir = temp_dir("loot-modifiers");
    let jar = dir.join("example.jar");
    let one = br#"{"type": "neoforge:add_table", "table": "example:seeds", "conditions": [
            {"condition": "neoforge:loot_table_id", "loot_table_id": "minecraft:blocks/short_grass"}]}"#;
    let two = br#"{"type": "neoforge:add_table", "table": "example:seeds", "conditions": [
            {"condition": "neoforge:loot_table_id", "loot_table_id": "minecraft:blocks/short_grass"},
            {"condition": "minecraft:random_chance", "chance": 0.5}]}"#;
    // A mod's own type is read by its own code: it stays as it was.
    let custom = br#"{"type": "example:swap", "conditions": [
            {"condition": "minecraft:random_chance", "chance": 0.5}]}"#;
    // `conditions` that is no list: the game must see it and refuse the file. Without the
    // key the table would be added to every other table.
    let malformed = br#"{"type": "neoforge:add_table", "table": "example:seeds", "conditions":
            {"condition": "neoforge:loot_table_id", "loot_table_id": "minecraft:blocks/short_grass"}}"#;
    let files: [(&str, &[u8]); 4] = [
        ("data/example/loot_modifiers/one.json", one),
        ("data/example/loot_modifiers/two.json", two),
        ("data/example/loot_modifiers/custom.json", custom),
        ("data/example/loot_modifiers/malformed.json", malformed),
    ];
    write_jar(&jar, &files);
    let info = example_jar();
    let out = dir.join("out");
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
    let read = |name: &str| -> Value {
        let file = out.join("carry/data/example/loot_modifiers").join(name);
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    let grass = json!({"type": "neoforge:loot_table_id",
        "loot_table_id": "minecraft:blocks/short_grass"});
    assert_eq!(
        read("one.json"),
        json!({"type": "neoforge:add_table", "condition": grass, "table": "example:seeds"})
    );
    let chance = json!({"type": "minecraft:random_chance", "chance": 0.5});
    assert_eq!(
        read("two.json"),
        json!({"type": "neoforge:add_table", "table": "example:seeds",
            "condition": {"type": "minecraft:all_of", "terms": [grass, chance]}})
    );
    for (name, unchanged) in [("custom.json", &custom[..]), ("malformed.json", malformed)] {
        let as_it_was: Value = serde_json::from_slice(unchanged).unwrap();
        assert_eq!(read(name), as_it_was, "{name}");
    }
    assert_eq!(report.loot_modifiers_upgraded, 2);
    fs::remove_dir_all(&dir).unwrap();
}

/// The oracle's recipes that passed `neoforge:conditions` are upgraded like any vanilla recipe;
/// recipes absent from the oracle stay outside.
#[test]
fn conditional_recipes_are_the_ones_neoforge_loaded() {
    let dir = temp_dir("port-pack-conditions");
    let jar = dir.join("gem-1.0.jar");
    let recipe = |flag: &str| {
        json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
            "result": {"id": "minecraft:stone_slab", "count": 2},
            "neoforge:conditions": [{"type": "gem:flag", "flag": flag}]})
        .to_string()
    };
    let other_mod =
        json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
        "result": {"id": "minecraft:stone_slab", "count": 2},
        "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}]})
        .to_string();
    write_entries(
        &jar,
        &[
            ("META-INF/neoforge.mods.toml", GEM_MANIFEST.to_owned()),
            ("data/gem/recipe/on.json", recipe("on")),
            ("data/gem/recipe/off.json", recipe("off")),
            ("data/gem/recipe/other.json", other_mod),
        ],
    );
    let info = crate::jar::read(&jar).unwrap();
    let pack = Pack {
        loaded: &|m| m == "gem",
        mods: &|_| false,
    };
    let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {},
        "recipes": {"gem:on": {"type": "minecraft:stonecutting"}}}))
    .unwrap();
    let out = dir.join("with-facts");
    let report = carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &pack,
        &BTreeMap::new(),
    )
    .unwrap();
    let on: Value =
        serde_json::from_slice(&fs::read(out.join("carry/data/gem/recipe/on.json")).unwrap())
            .unwrap();
    assert_eq!(on["ingredient"], json!("minecraft:stone"));
    assert!(on.get("neoforge:conditions").is_none());
    assert_eq!(
        report.recipes_off,
        ["data/gem/recipe/off.json", "data/gem/recipe/other.json"]
    );
    assert!(!out.join("carry/data/gem/recipe/off.json").exists());
    // Without the oracle: NeoForge's own conditions are read, a mod's own can't be.
    let out = dir.join("no-facts");
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    assert_eq!(
        report.recipes_off,
        [
            "data/gem/recipe/on.json",
            "data/gem/recipe/off.json",
            "data/gem/recipe/other.json"
        ]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// A machine's recipe behind a mod's own condition: what the oracle saw pass is dropped, NeoForge's own stays.
#[test]
fn conditions_only_a_mod_can_answer_are_dropped_from_kept_recipes() {
    let dir = temp_dir("port-pack-own-conditions");
    let jar = dir.join("gem-1.0.jar");
    let own = json!({"type": "gem:flag", "flag": "on"});
    let not_own = json!({"type": "neoforge:not", "value": {"type": "gem:flag", "flag": "off"}});
    let any = json!({"type": "neoforge:or", "values": [own, {"type": "neoforge:false"}]});
    let loaded = json!({"type": "neoforge:mod_loaded", "modid": "press"});
    let present = json!({"type": "neoforge:not", "value": {"type": "neoforge:mod_loaded", "modid": "absent"}});
    let recipe = |conditions: Value| {
        json!({"type": "press:pressing", "ingredients": [{"item": "minecraft:stone"}],
            "results": [{"id": "minecraft:gravel"}], "neoforge:conditions": conditions})
        .to_string()
    };
    write_entries(
        &jar,
        &[
            ("META-INF/neoforge.mods.toml", GEM_MANIFEST.to_owned()),
            ("data/gem/recipe/own.json", recipe(json!([own]))),
            (
                "data/gem/recipe/mixed.json",
                recipe(json!([own, loaded, not_own, any, present])),
            ),
            ("data/gem/recipe/plain.json", recipe(json!([loaded]))),
            ("data/gem/recipe/off.json", recipe(json!([own]))),
            (
                "data/gem/recipe/old.json",
                json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
                "result": {"item": "minecraft:gravel"}, "neoforge:conditions": [own]})
                .to_string(),
            ),
        ],
    );
    let info = crate::jar::read(&jar).unwrap();
    let pack = Pack {
        loaded: &|m| m == "gem" || m == "press",
        mods: &|_| false,
    };
    let ran = json!({"type": "press:pressing"});
    let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {},
        "recipes": {"gem:own": ran, "gem:mixed": ran, "gem:plain": ran, "gem:old": {"type": "minecraft:stonecutting"}}}))
    .unwrap();
    let out = dir.join("out");
    let report = carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &pack,
        &BTreeMap::new(),
    )
    .unwrap();
    let read = |name: &str| -> Value {
        let file = out.join(format!("carry/data/gem/recipe/{name}.json"));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    assert!(read("own").get("neoforge:conditions").is_none());
    assert_eq!(read("own")["results"], json!([{"id": "minecraft:gravel"}]));
    assert_eq!(
        read("mixed")["neoforge:conditions"],
        json!([loaded, present])
    );
    assert_eq!(read("plain")["neoforge:conditions"], json!([loaded]));
    // One of vanilla's types that is otherwise carried as it was.
    assert!(read("old").get("neoforge:conditions").is_none());
    assert_eq!(read("old")["result"], json!({"item": "minecraft:gravel"}));
    assert_eq!(report.recipes_off, ["data/gem/recipe/off.json"]);
    fs::remove_dir_all(&dir).unwrap();
}

/// Seeds place a block of another name (`BlockItem.getBlock`): the item is carried binding that block,
/// and an item whose block is left out stays out.
#[test]
fn items_place_their_block_of_another_name() {
    let dir = temp_dir("port-pack-seeds");
    let jar = dir.join("gem-1.0.jar");
    write_entries(&jar, &[("META-INF/neoforge.mods.toml", GEM_MANIFEST)]);
    let info = crate::jar::read(&jar).unwrap();
    let block = |class: &str, item: &str| {
        json!({"class": [class, "net.minecraft.world.level.block.Block"], "properties": {}, "default": "",
            "item": item, "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
            "jump_factor": 1.0, "states": {"": {"hardness": 2.0, "emission": 0, "requires_tool": false,
                "map_color_id": 13, "sound": {"break": "wood"}, "outline": [[0, 0, 0, 1, 1, 1]],
                "collision": [[0, 0, 0, 1, 1, 1]]}}})
    };
    let seeds = |b: &str| {
        json!({"class": "net.minecraft.world.item.ItemNameBlockItem", "max_stack_size": 64,
            "rarity": "common", "block": b})
    };
    let facts: Facts = serde_json::from_value(json!({
        "blocks": {
            "minecraft:oak_planks": block("net.minecraft.world.level.block.Block", "minecraft:oak_planks"),
            "gem:cabbages": block("gem.Cabbages", "gem:cabbage_seeds"),
        },
        "items": {"gem:cabbage_seeds": seeds("gem:cabbages"), "gem:lost_seeds": seeds("gem:lost")}
    }))
    .unwrap();
    let out = dir.join("out");
    let report = carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &STANDALONE,
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(
        report.items_unknown.keys().collect::<Vec<_>>(),
        ["lost_seeds"]
    );
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    let item = content
        .items
        .iter()
        .find(|i| i.id == "gem:cabbage_seeds")
        .unwrap();
    assert_eq!(item.block.as_deref(), Some("gem:cabbages"));
    fs::remove_dir_all(&dir).unwrap();
}

/// A block lower than its template is carried with its own boxes, and one that can be walked through
/// with none to collide with.
#[test]
fn blocks_are_carried_with_their_own_shapes() {
    let dir = temp_dir("port-pack-shapes");
    let jar = dir.join("gem-1.0.jar");
    write_entries(&jar, &[("META-INF/neoforge.mods.toml", GEM_MANIFEST)]);
    let info = crate::jar::read(&jar).unwrap();
    let block = |class: &str, item: &str, outline: &Value, collision: &Value| {
        json!({"class": [class, "net.minecraft.world.level.block.Block"], "properties": {}, "default": "",
            "item": item, "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
            "jump_factor": 1.0, "states": {"": {"hardness": 2.0, "emission": 0, "requires_tool": false,
                "map_color_id": 13, "sound": {"break": "wood"}, "outline": outline,
                "collision": collision}}})
    };
    let item = |b: &str| {
        json!({"class": "net.minecraft.world.item.BlockItem", "max_stack_size": 64,
            "rarity": "common", "block": b})
    };
    let (cube, low) = (json!([[0, 0, 0, 1, 1, 1]]), json!([[0, 0, 0, 1, 0.5, 1]]));
    let facts: Facts = serde_json::from_value(json!({
        "blocks": {
            "minecraft:oak_planks":
                block("net.minecraft.world.level.block.Block", "minecraft:oak_planks", &cube, &cube),
            "gem:bench": block("gem.Bench", "gem:bench", &low, &low),
            "gem:curtain": block("gem.Curtain", "gem:curtain", &low, &json!([])),
            "gem:crate": block("gem.Crate", "gem:crate", &cube, &cube),
        },
        "items": {"gem:bench": item("gem:bench"), "gem:curtain": item("gem:curtain"),
            "gem:crate": item("gem:crate")}
    }))
    .unwrap();
    let out = dir.join("out");
    carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &STANDALONE,
        &BTreeMap::new(),
    )
    .unwrap();
    // What was written loads as a content mod.
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    let shapes = |name: &str| {
        let file = carried.join(format!("data/gem/horizon/block/{name}.json"));
        let v: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        (v.get("shapes").cloned(), v.get("collision_shapes").cloned())
    };
    let only = |boxes: Value| Some(json!({ "default": boxes }));
    assert_eq!(shapes("bench"), (only(low.clone()), None));
    assert_eq!(shapes("curtain"), (only(low), only(json!([]))));
    assert_eq!(shapes("crate"), (None, None));
    fs::remove_dir_all(&dir).unwrap();
}

/// A jar entry whose name escapes through a Windows separator writes
/// nothing: not into `carry`, not into `outside`, nowhere.
#[test]
fn entry_names_cannot_escape_the_output() {
    let dir = temp_dir("port-pack-esc");
    let jar = dir.join("evil-1.0.jar");
    write_entries(
        &jar,
        &[
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"evil\"\nversion = \"1.0\"\n",
            ),
            ("data/evil/recipe/..\\..\\..\\evil.json", "{}"),
        ],
    );
    let info = crate::jar::read(&jar).unwrap();
    let out = dir.join("work/mods/evil");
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
    assert_eq!(report.copied, 0);
    assert!(report.outside.is_empty());
    assert!(!dir.join("evil.json").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// A 1.21.1 model drawing vanilla's chain is carried with 26.3's
/// `iron_chain` model and texture; other ids that start alike stay.
#[test]
fn carried_models_name_the_renamed_chain() {
    let dir = temp_dir("port-pack-chain");
    let jar = dir.join("pulley-1.0.jar");
    write_entries(
        &jar,
        &[
            (
                "META-INF/neoforge.mods.toml",
                "license = \"MIT\"\n[[mods]]\nmodId = \"pulley\"\nversion = \"1.0\"\n",
            ),
            (
                "assets/pulley/models/block/pulley.json",
                r#"{"parent": "block/chain", "textures": {"0": "minecraft:block/chain",
                    "1": "item/chain", "2": "pulley:block/chain",
                    "3": "minecraft:block/chain_command_block_back"}}"#,
            ),
        ],
    );
    let info = crate::jar::read(&jar).unwrap();
    let out = dir.join("work/mods/pulley");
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
    let model: Value = serde_json::from_slice(
        &fs::read(out.join("carry/assets/pulley/models/block/pulley.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        model,
        json!({"parent": "minecraft:block/iron_chain", "textures": {
            "0": "minecraft:block/iron_chain", "1": "minecraft:item/iron_chain",
            "2": "pulley:block/chain", "3": "minecraft:block/chain_command_block_back"}})
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// Tom's Simple Storage writes `"uvlock": "true"`: 1.21.1 read a block state variant with Gson, which
/// took strings for booleans and numbers; 26.3's codec does not, and the whole block state failed.
#[test]
fn block_state_variants_take_strings_as_their_booleans_and_numbers() {
    let mut state = json!({"multipart": [{"apply": {"uvlock": "true", "x": "90",
        "model": "t:block/cable"}, "when": {"x": "1", "down": "false"}}],
        "variants": {"": [{"model": "t:a", "y": 180, "weight": "3"}]}});
    assert!(renamed_assets(&mut state));
    assert_eq!(
        state,
        json!({"multipart": [{"apply": {"uvlock": true, "x": 90, "model": "t:block/cable"},
            "when": {"x": "1", "down": "false"}}],
            "variants": {"": [{"model": "t:a", "y": 180, "weight": 3}]}})
    );
}

/// 1.21.1's farmland template (`dirt` and `top`) is 26.3's `template_cube_bottom_top_indented`, whose
/// dirt is its `side` and `bottom` (26.3's farmland model).
#[test]
fn farmland_template_is_26_3s_indented_cube() {
    let mut model = json!({"parent": "block/template_farmland",
        "textures": {"dirt": "minecraft:block/gravel", "top": "m:block/raked"}});
    assert!(renamed_assets(&mut model));
    assert_eq!(
        model,
        json!({"parent": "minecraft:block/template_cube_bottom_top_indented", "textures": {
            "dirt": "minecraft:block/gravel", "side": "minecraft:block/gravel",
            "bottom": "minecraft:block/gravel", "top": "m:block/raked"}})
    );
}
