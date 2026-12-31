/// `BinomialDistributionGenerator.getIntUnsafe` reads `n` as an int: a uniform 0 to 1 is `Mth.nextInt`'s,
/// which gives both. A chance of 1 makes every trial count, so the result is `n`.
#[test]
fn a_binomial_count_draws_its_trials_as_an_integer() {
    let count = json!({"type":"minecraft:binomial","n":{"type":"minecraft:uniform","min":0,"max":1},"p":1.0});
    let mut random = LegacyRandom::new(7);
    let mut vanilla = LegacyRandom::new(7);
    let mut seen = [0; 2];
    for roll in 0..32 {
        let trials = vanilla.next_int_bound(2).unwrap();
        for _ in 0..trials {
            vanilla.next_float();
        }
        assert_eq!(int_provider(&count, &mut random), trials, "roll {roll}");
        seen[trials as usize] += 1;
    }
    assert!(seen[0] > 0 && seen[1] > 0, "{seen:?}");
}

/// A provider that picks its value by a condition is also evaluated among another's `inputs`.
#[test]
fn an_integer_provider_picks_conditional_inputs() {
    let picked = json!({"type":"conditional","condition":{},"on_true":5,"on_false":3});
    let sum = json!({"type":"add","inputs":[picked, 1]});
    for (holds, expected) in [(true, 6), (false, 4)] {
        let count = int_provider_with(&sum, &mut LegacyRandom::new(7), |_| holds);
        assert_eq!(count, Some(expected), "{holds}");
    }
}

#[test]
fn named_number_providers_follow_their_registry_and_stop_at_cycles() {
    use horizon_world::loot::LootLevel;
    let place = LootPlace {
        level: Some(LootLevel {
            int_providers: HashMap::from([
                ("p:n".to_owned(), json!({"type":"from_float","input":"p:n"})),
                ("p:loop".to_owned(), json!("p:loop")),
            ])
            .into(),
            float_providers: HashMap::from([("p:n".to_owned(), json!(3.75))]).into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut random = LegacyRandom::new(1);
    with_native_loot_place(place, || {
        assert_eq!(int_provider(&json!("p:n"), &mut random), 3);
        assert_eq!(int_provider(&json!("p:loop"), &mut random), 0);
    });
    assert_eq!(int_provider(&json!("p:n"), &mut random), 0);
}

#[test]
fn named_modifier_selectors_draw_once_and_preserve_numeric_types() {
    use horizon_world::loot::LootLevel;
    let place = LootPlace {
        level: Some(LootLevel {
            int_providers: HashMap::from([
                (
                    "p:n".to_owned(),
                    json!({"type":"conditional","condition":{},
                    "on_true":{"type":"from_float","input":"p:n"}, "on_false":"p:loop"}),
                ),
                ("p:loop".to_owned(), json!("p:loop")),
            ])
            .into(),
            float_providers: HashMap::from([(
                "p:n".to_owned(),
                json!({
                    "type":"weighted_list", "distribution":[{"weight":1,"data":6.75}]
                }),
            )])
            .into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    with_native_loot_place(place, || {
        let mut random = LegacyRandom::new(1);
        let mut decisions = [true, false].into_iter();
        let count = json!({"type":"add","inputs":[
            {"type":"uniform","min":1,"max":8}, "p:n"
        ]});
        let value = int_provider_with(&count, &mut random, |_| decisions.next().unwrap());
        // Java Random(1) draws 6 in [1,8], then consumes nextInt(1)
        // for the weighted list. Selecting first would give 1 + 6.
        assert_eq!(value, Some(12));
        assert_eq!(random.next_int(), 1_761_283_695);
        assert_eq!(
            int_provider_with(&count, &mut random, |_| decisions.next().unwrap()),
            None
        );
    });
}

#[test]
fn a_zero_float_modulus_skips_the_dividends_selector() {
    let count = json!({"type":"from_float", "input":{
        "type":"mod", "right":0.0,
        "left":{"type":"weighted_list","distribution":[{"weight":1,"data":7.0}]}
    }});
    let mut random = LegacyRandom::new(1);
    assert_eq!(int_provider_with(&count, &mut random, |_| false), Some(0));
    // Java Random(1), with no draws before nextInt().
    assert_eq!(random.next_int(), -1_155_869_325);
}

/// `Instrument.DIRECT_CODEC` reads `durability_damage` as a non-negative
/// int that defaults to 0: the built-in instruments leave it out, and a
/// datapack's or an inline instrument sets how much a horn wears per use.
#[test]
fn an_instrument_durability_damage_is_a_non_negative_int() {
    let instrument = |durability_damage: Option<i32>| {
        let mut value = json!({
            "sound_event": "minecraft:item.goat_horn.sound.0",
            "use_duration": 1.0,
            "range": 64.0,
        });
        if let Some(damage) = durability_damage {
            value["durability_damage"] = json!(damage);
        }
        parse_instrument(&value).durability_damage
    };
    assert_eq!(instrument(None), 0);
    assert_eq!(instrument(Some(3)), 3);
    // NON_NEGATIVE_INT: a negative value never wears a horn.
    assert_eq!(instrument(Some(-3)), 0);
}

/// The ids `/loot ... loot <id>` takes: a content mod's table in the
/// root and a world pack's table over it.
#[test]
fn weapon_damage_comes_from_the_stack() {
    let items = Items::for_tests(HashMap::new());
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.data_mut().set_other(
        "minecraft:weapon",
        Some(Tag::compound([("item_damage_per_attack", Tag::Int(3))])),
    );
    assert_eq!(items.weapon_damage(&sword), Some(3));
    sword.data_mut().set_other(
        "!minecraft:weapon",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(items.weapon_damage(&sword), None);
}

#[test]
fn weapon_disable_blocking_comes_from_the_stack() {
    let root = std::env::temp_dir().join(format!(
        "horizon-weapon-disable-blocking-{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick":{},"minecraft:diamond_axe":{"minecraft:weapon":{"disable_blocking_for_seconds":5.0}}}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let mut axe = ItemStack::new("minecraft:diamond_axe", 1);
    assert_eq!(items.weapon_disable_blocking(&axe), 5.0);
    for item in ["minecraft:stick", "test:unknown", "minecraft:air"] {
        assert_eq!(items.weapon_disable_blocking(&ItemStack::new(item, 1)), 0.0);
    }

    // A replacement component uses the codec's zero default, not the axe's.
    let empty = crate::item_data::command_components("[weapon={}]").unwrap();
    (axe.damage, axe.extra) = crate::item_data::decode_components(Some(&empty));
    assert_eq!(items.weapon_disable_blocking(&axe), 0.0);

    let custom =
        crate::item_data::command_components("[weapon={disable_blocking_for_seconds:1.5f}]")
            .unwrap();
    (axe.damage, axe.extra) = crate::item_data::decode_components(Some(&custom));
    assert_eq!(items.weapon_disable_blocking(&axe), 1.5);
    let mut stick = ItemStack::new("minecraft:stick", 1);
    (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&custom));
    assert_eq!(items.weapon_disable_blocking(&stick), 1.5);
    stick.count = 0;
    assert_eq!(items.weapon_disable_blocking(&stick), 0.0);
    stick.count = 1;
    stick.item = "minecraft:air".into();
    assert_eq!(items.weapon_disable_blocking(&stick), 0.0);

    axe.data_mut().set_other(
        "!minecraft:weapon",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(items.weapon_disable_blocking(&axe), 0.0);
    let removal = crate::item_data::command_components("[!weapon]").unwrap();
    (axe.damage, axe.extra) = crate::item_data::decode_components(Some(&removal));
    let restored = crate::item_nbt::item_from_nbt(&crate::item_nbt::item_to_nbt(&axe)).unwrap();
    assert_eq!(items.weapon_disable_blocking(&restored), 0.0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn loot_table_ids_list_the_roots_and_the_packs_tables() {
    let root = std::env::temp_dir().join(format!("horizon-loot-ids-{}", std::process::id()));
    fs::create_dir_all(root.join("data/mymod/loot_table/rooms")).unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    fs::write(
        root.join("data/mymod/loot_table/rooms/a.json"),
        r#"{"pools":[]}"#,
    )
    .unwrap();
    let pack = [(
        "loot_table/mypack:b".to_owned(),
        vec![br#"{"pools":[]}"#.to_vec()],
    )];
    let items = Items::catalog(
        &root,
        &PackOverlay::new(&pack),
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    let mut ids: Vec<&str> = items.loot_table_ids().collect();
    ids.sort();
    assert_eq!(ids, ["mymod:rooms/a", "mypack:b"]);
    fs::remove_dir_all(root).unwrap();
}

/// Songs load under their own namespace beside vanilla's through the resource overlay.
#[test]
fn content_mod_songs_load_under_their_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-songs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for ns in ["minecraft", "mymod"] {
        fs::create_dir_all(root.join(format!("data/{ns}/jukebox_song"))).unwrap();
    }
    fs::write(root.join("items.json"), "{}").unwrap();
    let song = json!({"sound_event": "mymod:music_disc.tune", "length_in_seconds": 5.0, "comparator_output": 3, "description": "tune"});
    fs::write(
        root.join("data/mymod/jukebox_song/tune.json"),
        song.to_string(),
    )
    .unwrap();
    fs::write(
        root.join("data/minecraft/jukebox_song/cat.json"),
        json!({"sound_event": "minecraft:music_disc.cat", "length_in_seconds": 185.0, "comparator_output": 2, "description": "cat"}).to_string(),
    )
    .unwrap();

    let songs = load_songs(&root, &PackOverlay::NONE);
    assert!(songs.contains_key("mymod:tune"));
    let tune = &songs["mymod:tune"];
    assert_eq!(tune.sound, "mymod:music_disc.tune");
    assert_eq!((tune.length_ticks, tune.comparator), (100, 3));
    assert!(songs.contains_key("minecraft:cat"));
    assert!(!songs.contains_key("minecraft:tune"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn server_json_conditions_filter_selected_songs_instruments_and_enchantments() {
    let root = std::env::temp_dir().join(format!("horizon-server-json-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mut files = Vec::new();
    for kind in ["jukebox_song", "instrument", "enchantment"] {
        let dir = root.join("data/demo").join(kind);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("entry.json"), "{}").unwrap();
        files.push((format!("{kind}/demo:entry"), vec![
            b"{}".to_vec(),
            json!({"neoforge:conditions":[{"type":"neoforge:mod_loaded","modid":"provider"}],"description":"winning","max_level":7}).to_string().into_bytes(),
        ]));
        files.push((
            format!("{kind}/demo:unknown"),
            vec![
                json!({"neoforge:conditions":[{"type":"unsupported"}]})
                    .to_string()
                    .into_bytes(),
            ],
        ));
    }
    let off = PackOverlay {
        files: &files,
        ..PackOverlay::NONE
    };
    let enabled = horizon_world::conditions::LoadConditions::new(["provider"]);
    let on = PackOverlay {
        files: &files,
        conditions: &enabled,
        hidden: &[],
    };
    for kind in ["jukebox_song", "instrument", "enchantment"] {
        assert!(data_files(&root, kind, &off).is_empty());
        let selected = data_files(&root, kind, &on);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected["demo:entry"]["description"], "winning");
    }
    assert!(load_songs(&root, &off).is_empty());
    assert_eq!(
        load_songs(&root, &on)["demo:entry"].description,
        json!("winning")
    );
    assert!(load_instruments(&root, &off).is_empty());
    assert!(load_instruments(&root, &on).contains_key("demo:entry"));
    fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    assert!(
        crate::enchant::Enchantments::load_with(&root, &off, &defaults)
            .unwrap()
            .list
            .is_empty()
    );
    let enchantments = crate::enchant::Enchantments::load_with(&root, &on, &defaults).unwrap();
    assert_eq!(enchantments.list.len(), 1);
    assert_eq!(enchantments.list[0].max_level, 7);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tag_conditions_use_enabled_server_ids_before_each_replace_and_reload() {
    use horizon_mod_package::enabled::EnabledMods;
    use mod_vocab::Side;
    let root = std::env::temp_dir().join(format!(
        "horizon-conditional-tags-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir = root.join("data/visuals/tags/block");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        root.join(crate::content_namespaces::MARKER),
        r#"["visuals"]"#,
    )
    .unwrap();
    let condition = json!([{"type":"neoforge:mod_loaded","modid":"code_only"}]);
    fs::write(
        dir.join("base.json"),
        serde_json::to_vec(&json!({
            "neoforge:conditions": condition,
            "values": ["minecraft:stone"]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join("namespace.json"),
        serde_json::to_vec(&json!({
            "neoforge:conditions": [{"type":"neoforge:mod_loaded","modid":"visuals"}],
            "values": ["minecraft:stone"]
        }))
        .unwrap(),
    )
    .unwrap();
    let bytes = |value: Value| serde_json::to_vec(&value).unwrap();
    let files = vec![
        (
            "tags/visuals:block/layers".to_owned(),
            vec![
                bytes(json!({"values":["minecraft:stone"]})),
                bytes(json!({"neoforge:conditions": condition, "replace":true,
                "values":["minecraft:dirt"]})),
                bytes(json!({"neoforge:conditions":[{"type":"unknown:condition"}],
                "replace":true,"values":["minecraft:iron_block"]})),
                bytes(json!({"values":["minecraft:gold_block"]})),
            ],
        ),
        (
            "tags/visuals:block/absent".to_owned(),
            vec![bytes(json!({
                "neoforge:conditions":[{"type":"neoforge:not","value":{"type":"neoforge:true"}}],
                "replace":true,"values":["minecraft:iron_block"]
            }))],
        ),
    ];
    let overlay = PackOverlay::new(&files);
    for side in [None, Some(Side::Client), Some(Side::Both), None] {
        let inventory = EnabledMods::new(side.map(|side| ("code_only".into(), side)));
        fs::write(
            root.join(horizon_mod_package::enabled::MARKER),
            serde_json::to_vec(&inventory).unwrap(),
        )
        .unwrap();
        let loaded = load_tag_lists(&root, "block", &overlay).unwrap();
        assert_eq!(
            loaded["visuals:layers"],
            ["minecraft:iron_block", "minecraft:gold_block"]
        );
        assert_eq!(loaded["visuals:base"], ["minecraft:stone"]);
        assert!(
            loaded.contains_key("visuals:namespace"),
            "tag conditions are not evaluated"
        );
        assert!(
            loaded.contains_key("visuals:absent"),
            "tag conditions do not skip layers"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn jukebox_container_defaults_respect_filters_and_higher_packs() {
    let root = std::env::temp_dir().join(format!("horizon-jukebox-tag-{}", std::process::id()));
    let tag = "minecraft:jukebox_containers";
    let defaults = load_tag_lists(&root, "block", &PackOverlay::NONE).unwrap();
    assert!(defaults[tag].iter().any(|id| id == "minecraft:chest"));
    let hidden = [horizon_world::pack_filter::PackFilter::from_meta(
        "file/test",
        &json!({"filter":{"block":[{"namespace":"minecraft","path":"^tags/block/jukebox_containers[.]json$"}]}}),
    ).unwrap()];
    let filtered = PackOverlay {
        hidden: &hidden,
        ..PackOverlay::NONE
    };
    assert!(
        !load_tag_lists(&root, "block", &filtered)
            .unwrap()
            .contains_key(tag)
    );
    let files = [(
        "tags/minecraft:block/jukebox_containers".to_owned(),
        vec![
            json!({"values":["minecraft:barrel"]})
                .to_string()
                .into_bytes(),
        ],
    )];
    let higher = PackOverlay {
        files: &files,
        ..filtered
    };
    assert_eq!(
        load_tag_lists(&root, "block", &higher).unwrap()[tag],
        ["minecraft:barrel"]
    );
    let files = [(
        "tags/minecraft:block/jukebox_containers".to_owned(),
        vec![json!({"replace":true,"values":[]}).to_string().into_bytes()],
    )];
    let removed = PackOverlay {
        files: &files,
        ..PackOverlay::NONE
    };
    assert!(
        load_tag_lists(&root, "block", &removed)
            .unwrap()
            .get(tag)
            .is_none_or(|values| values.is_empty())
    );
}

/// A pack's `filter` hides the root's own tag file: only the pack's
/// entries are left, as if the pack had `"replace": true`.
#[test]
fn a_pack_filter_hides_the_roots_tag_file() {
    let root = std::env::temp_dir().join(format!("horizon-tag-filter-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/tags/item")).unwrap();
    fs::write(
        root.join("data/minecraft/tags/item/logs.json"),
        json!({"values": ["minecraft:oak_log"]}).to_string(),
    )
    .unwrap();
    let filter = horizon_world::pack_filter::PackFilter::from_meta(
        "file/test",
        &json!({"filter": {"block": [{"namespace": "minecraft", "path": "^tags/item/"}]}}),
    )
    .unwrap();
    let files = [(
        "tags/minecraft:item/logs".to_owned(),
        vec![
            json!({"values": ["minecraft:stone"]})
                .to_string()
                .into_bytes(),
        ],
    )];
    let hidden = [filter];
    let overlay = PackOverlay {
        files: &files,
        hidden: &hidden,
        ..PackOverlay::NONE
    };
    let loaded = load_tag_lists(&root, "item", &overlay).unwrap();
    assert_eq!(loaded["minecraft:logs"], ["minecraft:stone"]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_higher_packs_remove_takes_entries_out_of_a_tag() {
    let root = std::env::temp_dir().join(format!("horizon-tag-remove-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let bytes = |value: Value| serde_json::to_vec(&value).unwrap();
    let files = vec![
        (
            "tags/test:item/things".to_owned(),
            vec![
                bytes(json!({"values": ["minecraft:stone", "minecraft:dirt", "#test:other"]})),
                bytes(json!({"values": [], "remove": ["minecraft:dirt", "#test:other"]})),
                bytes(json!({"neoforge:conditions": [{"type": "neoforge:not",
                "value": {"type": "neoforge:true"}}], "values": [], "remove": ["minecraft:stone"]})),
            ],
        ),
        (
            "tags/test:item/other".to_owned(),
            vec![bytes(json!({"values": ["minecraft:sand"]}))],
        ),
    ];
    let loaded = load_tag_lists(&root, "item", &PackOverlay::new(&files)).unwrap();
    assert!(loaded["test:things"].is_empty());
    assert_eq!(loaded["test:other"], ["minecraft:sand"]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn potion_tags_resolve_both_freezing_potions() {
    let root = std::env::temp_dir().join(format!("horizon-potion-tags-{}", std::process::id()));
    let dir = root.join("data/minecraft/tags/potion");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("tradeable.json"),
        json!({"values": ["minecraft:swiftness", "minecraft:freezing", "minecraft:long_freezing"]})
            .to_string(),
    )
    .unwrap();
    let tags = load_tag_lists(&root, "potion", &PackOverlay::NONE).unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        tags.get("minecraft:tradeable").map(Vec::as_slice),
        Some(
            [
                "minecraft:swiftness".to_owned(),
                "minecraft:freezing".to_owned(),
                "minecraft:long_freezing".to_owned()
            ]
            .as_slice()
        )
    );
}

#[test]
fn malformed_tag_files_are_skipped_and_valid_ones_still_load() {
    let root = std::env::temp_dir().join(format!(
        "horizon-tag-malformed-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir = root.join("data/minecraft/tags/worldgen/biome");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("valid.json"),
        json!({"values": ["minecraft:plains"]}).to_string(),
    )
    .unwrap();
    fs::write(dir.join("broken.json"), "{").unwrap();
    let files = vec![
        (
            "tags/minecraft:worldgen/biome/valid".to_owned(),
            vec![
                json!({"values": ["minecraft:desert"]})
                    .to_string()
                    .into_bytes(),
            ],
        ),
        (
            "tags/minecraft:worldgen/biome/packbroken".to_owned(),
            vec![
                b"{".to_vec(),
                json!({"values": ["minecraft:taiga"]})
                    .to_string()
                    .into_bytes(),
            ],
        ),
    ];
    let loaded = load_tag_lists(&root, "worldgen/biome", &PackOverlay::new(&files)).unwrap();
    assert_eq!(
        loaded["minecraft:valid"],
        ["minecraft:plains", "minecraft:desert"]
    );
    assert!(!loaded.contains_key("minecraft:broken"), "{loaded:?}");
    assert_eq!(loaded["minecraft:packbroken"], ["minecraft:taiga"]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn attribute_modifiers_come_from_the_stack() {
    let items = Items::for_tests(HashMap::new());
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    let attack = Tag::compound([
        ("type", Tag::String("minecraft:attack_damage".into())),
        ("id", Tag::String("minecraft:test".into())),
        ("amount", Tag::Double(0.1f64.to_bits())),
        ("operation", Tag::String("add_value".into())),
        ("slot", Tag::String("mainhand".into())),
    ]);
    sword.data_mut().set_other(
        "minecraft:attribute_modifiers",
        Some(Tag::List(vec![attack])),
    );
    let modifiers = sword.default_attribute_modifiers(&items);
    assert_eq!(modifiers.len(), 1);
    assert_eq!(modifiers[0].attribute, "minecraft:attack_damage");
    // A double, as `AttributeModifier.amount`: not rounded through a float.
    assert_eq!(modifiers[0].amount, 0.1);
    drop(modifiers);
    sword.data_mut().set_other(
        "!minecraft:attribute_modifiers",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(sword.default_attribute_modifiers(&items).is_empty());
}

#[test]
fn admitted_tool_rules_override_defaults_and_removals_survive_saving() {
    let root = std::env::temp_dir().join(format!("horizon-tool-components-{}", std::process::id()));
    fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    fs::write(root.join("items.json"), r#"{"minecraft:stick":{},"minecraft:diamond_pickaxe":{"minecraft:max_damage":1561,"minecraft:tool":{"rules":[{"blocks":"minecraft:stone","speed":8.0,"correct_for_drops":true}],"damage_per_block":1}}}"#).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    let mut pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
    assert_eq!(items.mining_speed(Some(&pick), "minecraft:stone"), 8.0);
    assert!(items.correct_for_drops(Some(&pick), "minecraft:stone"));
    let removal = crate::item_data::command_components("[!tool]").unwrap();
    (pick.damage, pick.extra) = crate::item_data::decode_components(Some(&removal));
    let restored = crate::item_nbt::item_from_nbt(&crate::item_nbt::item_to_nbt(&pick)).unwrap();
    assert_eq!(items.mining_speed(Some(&restored), "minecraft:stone"), 1.0);
    assert!(!items.correct_for_drops(Some(&restored), "minecraft:stone"));
    assert_eq!(items.mining_damage(&restored), None);
    let mut stick = ItemStack::new("minecraft:stick", 1);
    let tool = crate::item_data::command_components(r#"[tool={rules:[{blocks:"stone",correct_for_drops:false},{blocks:["stone","dirt"],speed:7.0f,correct_for_drops:true},{blocks:"stone",speed:90.0f}],default_mining_speed:2.0f,damage_per_block:3}]"#).unwrap();
    (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&tool));
    assert_eq!(items.mining_speed(Some(&stick), "minecraft:stone"), 7.0);
    assert!(!items.correct_for_drops(Some(&stick), "minecraft:stone"));
    assert_eq!(items.mining_speed(Some(&stick), "minecraft:cobweb"), 2.0);
    assert_eq!(items.mining_damage(&stick), Some(3));
    assert_eq!(items.mining_damage_capacity(&stick), 0);
    stick
        .data_mut()
        .set_other("minecraft:max_damage", Some(Tag::Int(20)));
    assert_eq!(
        items.mining_damage_capacity(&stick),
        0,
        "MAX_DAMAGE alone does not supply DAMAGE"
    );
    stick.count = 0;
    assert_eq!(items.mining_speed(Some(&stick), "minecraft:stone"), 1.0);
    assert!(!items.correct_for_drops(Some(&stick), "minecraft:stone"));
    assert_eq!(items.mining_damage(&stick), None);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn command_loot_keeps_zero_positions_without_changing_filtered_rolls() {
    let mut items = Items::for_tests(HashMap::new());
    let zero = json!({"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
        "modifier":{"type":"minecraft:set_count","count":0}}]});
    let positive =
        json!({"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot"}]});
    let flat = json!({"pools":[zero, positive]});
    let empty = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:empty"}]}]});
    let nested =
        json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","value":flat}]}]});
    let random = json!({"pools":[zero, {"rolls":{"type":"minecraft:uniform","min":1,"max":3},
        "entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot"},
                   {"type":"minecraft:item","name":"minecraft:gold_ingot"}]}]});
    let summary = |stacks: Vec<ItemStack>| {
        stacks
            .into_iter()
            .map(|s| (s.item.to_string(), s.count))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        summary(items.inline_loot_table_for_command(&flat, None, &mut LegacyRandom::new(39), true)),
        vec![
            ("minecraft:iron_ingot".into(), 0),
            ("minecraft:iron_ingot".into(), 1)
        ]
    );
    assert!(
        items
            .inline_loot_table_for_command(&empty, None, &mut LegacyRandom::new(39), true)
            .is_empty(),
        "EmptyLootItem emits nothing, rather than an empty item position"
    );
    let deferred = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:dynamic","name":"minecraft:contents"}],
        "modifier":{"type":"minecraft:set_count","count":0}}]});
    assert!(
        items
            .inline_loot_table_for_command(&deferred, None, &mut LegacyRandom::new(39), true)
            .is_empty(),
        "deferred dynamic placeholders are not emitted items"
    );
    for table in [flat, empty, nested, random, deferred] {
        items.loot = Arc::new(
            [
                ("test:table".into(), table.clone()),
                ("minecraft:entities/pig".into(), table.clone()),
            ]
            .into_iter()
            .collect(),
        );
        for seed in 0..32 {
            let mut natural_rng = LegacyRandom::new(seed);
            let natural =
                summary(items.inline_loot_table_with_tool(&table, None, &mut natural_rng));
            let continuation = natural_rng.next_long();
            let mut command_rng = LegacyRandom::new(seed);
            let command = items.inline_loot_table_for_command(&table, None, &mut command_rng, true);
            assert_eq!(
                summary(command.into_iter().filter(|s| s.count > 0).collect()),
                natural
            );
            assert_eq!(
                command_rng.next_long(),
                continuation,
                "output policy consumes no randomness"
            );
            let mut named_rng = LegacyRandom::new(seed);
            let named =
                items.loot_table_for_command("test:table", false, None, &mut named_rng, true);
            assert_eq!(
                summary(named.into_iter().filter(|s| s.count > 0).collect()),
                natural
            );
            assert_eq!(named_rng.next_long(), continuation);
            let mut entity_rng = LegacyRandom::new(seed);
            let entity = items.entity_drops_for_command(
                "minecraft:entities/pig",
                false,
                None,
                &mut entity_rng,
                true,
            );
            assert_eq!(
                summary(entity.into_iter().filter(|s| s.count > 0).collect()),
                natural
            );
            assert_eq!(entity_rng.next_long(), continuation);
        }
    }
}

/// `LootCommand.dropFishingLoot` carries TOOL even for an inline holder.
#[test]
fn inline_fishing_keeps_the_actual_tool_context() {
    let mut items = Items::for_tests(HashMap::new());
    let table = |tool| {
        json!({"type":"minecraft:fishing","pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":"minecraft:diamond",
            "condition":{"type":"minecraft:match_tool","predicate":{"items":tool}}
        }]}]})
    };
    let rod_table = table("minecraft:fishing_rod");
    let stick_table = table("minecraft:stick");
    let unconditioned = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    items.loot = Arc::new(
        [
            ("test:rod".to_owned(), rod_table.clone()),
            ("test:stick".to_owned(), stick_table.clone()),
            ("test:plain".to_owned(), unconditioned.clone()),
        ]
        .into_iter()
        .collect(),
    );
    let rod = ItemStack::new("minecraft:fishing_rod", 1);
    let stick = ItemStack::new("minecraft:stick", 1);
    let summary = |drops: Vec<ItemStack>| {
        drops
            .into_iter()
            .map(|s| (s.item.to_string(), s.count))
            .collect::<Vec<_>>()
    };
    for (id, table, matches) in [
        ("test:rod", &rod_table, [false, true, false]),
        ("test:stick", &stick_table, [false, false, true]),
        ("test:plain", &unconditioned, [true, true, true]),
    ] {
        for (held, matches) in [None, Some(&rod), Some(&stick)].into_iter().zip(matches) {
            let expected = if matches {
                vec![("minecraft:diamond".to_owned(), 1)]
            } else {
                vec![]
            };
            let mut named_rng = LegacyRandom::new(41);
            assert_eq!(
                summary(items.loot_table(id, false, held, &mut named_rng)),
                expected
            );
            let mut inline_rng = LegacyRandom::new(41);
            assert_eq!(
                summary(items.inline_loot_table_with_tool(table, held, &mut inline_rng)),
                expected
            );
            let mut command_rng = LegacyRandom::new(41);
            assert_eq!(
                summary(items.inline_loot_table_for_command(table, held, &mut command_rng, true)),
                expected
            );
            let continuation = named_rng.next_long();
            assert_eq!(
                inline_rng.next_long(),
                continuation,
                "same evaluator draw order"
            );
            assert_eq!(
                command_rng.next_long(),
                continuation,
                "command output keeps TOOL and draw order"
            );
        }
        let mut random = LegacyRandom::new(41);
        let legacy = summary(items.inline_loot_table(table, &mut random));
        assert_eq!(
            legacy,
            if matches[0] {
                vec![("minecraft:diamond".to_owned(), 1)]
            } else {
                vec![]
            }
        );
    }
}

#[test]
fn loaded_block_and_item_tags_answer_membership() {
    let mut items = super::Items::for_tests(std::collections::HashMap::from([(
        "test:items".into(),
        ["test:apple".into()].into_iter().collect(),
    )]));
    items.block_tags.insert(
        "test:blocks".into(),
        ["test:stone".into()].into_iter().collect(),
    );
    assert!(items.block_in_tag("test:blocks", "test:stone"));
    assert!(!items.block_in_tag("test:blocks", "test:dirt"));
    assert!(!items.block_in_tag("test:missing", "test:stone"));
    assert!(items.item_in_tag("test:items", "test:apple"));
    assert!(!items.item_in_tag("test:items", "test:stone"));
    assert!(!items.item_in_tag("test:missing", "test:apple"));
}

/// `LootTable.createStackSplitter`: a block's or a mob's drop above its
/// item's stack size comes out as stacks of at most that size, in order,
/// an unstackable item one by one; splitting draws nothing from the random.
#[test]
fn oversized_drops_split_into_full_stacks() {
    let mut items = Items::for_tests(HashMap::new());
    for (id, max) in [
        ("minecraft:ender_pearl", 16),
        ("minecraft:diamond_sword", 1),
    ] {
        Arc::make_mut(&mut items.items).insert(
            Arc::from(id),
            ItemInfo {
                id: Arc::from(id),
                max_stack: max,
                components: vec!["minecraft:max_stack_size".into()],
                ..ItemInfo::default()
            },
        );
    }
    let table = json!({"pools":[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:ender_pearl",
            "modifier":[{"type":"minecraft:set_count","count":40}]}]},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond_sword",
            "modifier":[{"type":"minecraft:set_count","count":3}]}]},
        {"rolls":1,"condition":{"type":"minecraft:random_chance","chance":0.0},"entries":[
            {"type":"minecraft:item","name":"minecraft:stick"}]}]});
    items.loot = Arc::new(
        [("minecraft:entities/test".to_owned(), table.clone())]
            .into_iter()
            .collect(),
    );
    let summary = |drops: Vec<ItemStack>| {
        drops
            .into_iter()
            .map(|s| format!("{} {}", s.item, s.count))
            .collect::<Vec<_>>()
    };
    let expected = [
        "minecraft:ender_pearl 16",
        "minecraft:ender_pearl 16",
        "minecraft:ender_pearl 8",
        "minecraft:diamond_sword 1",
        "minecraft:diamond_sword 1",
        "minecraft:diamond_sword 1",
    ];
    let props = horizon_world::chunk::BlockProperties::new();
    let mut random = LegacyRandom::new(5);
    let block = items.roll_block_table(
        &table,
        "minecraft:stone",
        &props,
        BlockLootRoll::default(),
        &mut random,
    );
    assert_eq!(summary(items.split_stacks(block)), expected);
    let mut unsplit = LegacyRandom::new(5);
    let _ = ctx(&items, None, &props, "minecraft:stone").evaluate(&table, &mut unsplit);
    // The last pool's chance draws: the random has moved on, as far as unsplit.
    assert_ne!(random.clone().next_long(), LegacyRandom::new(5).next_long());
    assert_eq!(random.next_long(), unsplit.next_long());
    let mob = items.entity_drops(
        "minecraft:entities/test",
        false,
        None,
        &mut LegacyRandom::new(5),
    );
    assert_eq!(summary(mob), expected);
}

/// `NestedLootTable`: a `loot_table` entry, by id or inline, rolls that
/// table in full and applies its own functions to each stack; a table
/// never rolls inside itself.
#[test]
fn loot_table_entries_roll_their_table() {
    let mut items = Items::for_tests(HashMap::new());
    let diamond = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    items.loot = Arc::new(
        [
            ("test:inner", diamond.clone()),
            ("test:outer", json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table",
                "value":"test:inner","modifier":[{"type":"minecraft:set_count","count":3}]}]}]})),
            ("test:inline", json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table",
                "value":diamond}]}]})),
            ("test:loop", json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table",
                "value":"test:loop"}]},{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]})),
        ]
        .map(|(id, t)| (id.to_owned(), t))
        .into_iter()
        .collect(),
    );
    let roll = |id: &str| {
        items
            .loot_table(id, false, None, &mut LegacyRandom::new(1))
            .into_iter()
            .map(|s| format!("{} {}", s.item, s.count))
            .collect::<Vec<_>>()
    };
    assert_eq!(roll("test:outer"), ["minecraft:diamond 3"]);
    assert_eq!(roll("test:inline"), ["minecraft:diamond 1"]);
    // `test:loop` is already rolling: its own entry adds nothing.
    assert_eq!(roll("test:loop"), ["minecraft:stick 1"]);
}

/// `TagEntry`: with `expand` the tag entry is one choice per item in the
/// tag; without it, choosing the entry emits a stack of every item.
#[test]
fn loot_tag_entries_expand_per_item_or_emit_the_whole_tag() {
    let mut items = Items::for_tests(HashMap::new());
    items.set_tags(
        TagRegistry::Item,
        HashMap::from([(
            "minecraft:wool".to_owned(),
            vec![
                "minecraft:white_wool".to_owned(),
                "minecraft:orange_wool".to_owned(),
                "minecraft:red_wool".to_owned(),
            ],
        )]),
    );
    let table = |expand: bool| {
        json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:tag",
            "items":"#minecraft:wool","expand":expand}]}]})
    };
    let summary = |stacks: Vec<ItemStack>| {
        stacks
            .into_iter()
            .map(|s| s.item.to_string())
            .collect::<Vec<_>>()
    };
    // Expanded, a roll takes exactly one of the tag's items, and every
    // item is a candidate of its own.
    let mut seen = HashSet::new();
    for seed in 0..32 {
        let rolled = summary(items.inline_loot_table(&table(true), &mut LegacyRandom::new(seed)));
        assert_eq!(
            rolled.len(),
            1,
            "one expanded candidate and one roll is one stack: {rolled:?}"
        );
        seen.extend(rolled);
    }
    assert_eq!(
        seen,
        HashSet::from([
            "minecraft:white_wool".to_owned(),
            "minecraft:orange_wool".to_owned(),
            "minecraft:red_wool".to_owned(),
        ])
    );
    // Unexpanded, the chosen entry emits the whole tag, in tag order.
    assert_eq!(
        summary(items.inline_loot_table(&table(false), &mut LegacyRandom::new(1))),
        [
            "minecraft:white_wool",
            "minecraft:orange_wool",
            "minecraft:red_wool"
        ]
    );
}

/// An unqualified tag name (`#wool`) resolves in the `minecraft`
/// namespace, exactly like `#minecraft:wool` (`ResourceLocation`).
#[test]
fn loot_tag_entry_without_namespace_uses_the_minecraft_default() {
    let mut items = Items::for_tests(HashMap::new());
    items.set_tags(
        TagRegistry::Item,
        HashMap::from([(
            "minecraft:wool".to_owned(),
            vec![
                "minecraft:white_wool".to_owned(),
                "minecraft:orange_wool".to_owned(),
                "minecraft:red_wool".to_owned(),
            ],
        )]),
    );
    let table = |expand: bool| {
        json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:tag",
            "items":"#wool","expand":expand}]}]})
    };
    // Unexpanded, `#wool` emits every member of `minecraft:wool`.
    let rolled = items.inline_loot_table(&table(false), &mut LegacyRandom::new(1));
    assert_eq!(
        rolled
            .iter()
            .map(|s| s.item.to_string())
            .collect::<Vec<_>>(),
        [
            "minecraft:white_wool",
            "minecraft:orange_wool",
            "minecraft:red_wool"
        ]
    );
    // Expanded, it yields one candidate per member, so one roll is one stack.
    let expanded = items.inline_loot_table(&table(true), &mut LegacyRandom::new(1));
    assert_eq!(expanded.len(), 1, "one expanded candidate: {expanded:?}");
}

/// `Blocks.wallVariant`: a wall block without a table of its own drops
/// from its standing block's (vanilla's tables: `blocks/torch` for
/// `wall_torch`, `blocks/oak_sign` for `oak_wall_sign`...).
#[test]
fn wall_blocks_use_the_standing_blocks_table() {
    let facts = br#"{"defaults":{"minecraft:air":0,"minecraft:wall_torch":1,
        "minecraft:oak_wall_sign":2,"minecraft:skeleton_wall_skull":3,
        "minecraft:dead_brain_coral_wall_fan":4,"test:wall_lamp":5,"minecraft:cobblestone_wall":6},
        "states":[
        ["air",true,false,"","minecraft:air"],
        ["a",false,false,"","minecraft:wall_torch"],
        ["b",false,false,"","minecraft:oak_wall_sign"],
        ["c",false,false,"","minecraft:skeleton_wall_skull"],
        ["d",false,false,"","minecraft:dead_brain_coral_wall_fan"],
        ["e",false,false,"","test:wall_lamp"],
        ["f",false,false,"","minecraft:cobblestone_wall"]
    ]}"#;
    let registry = BlockRegistry::from_facts_json(&facts[..]).unwrap();
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new(
        [
            "minecraft:blocks/torch",
            "minecraft:blocks/oak_sign",
            "minecraft:blocks/skeleton_skull",
            "minecraft:blocks/dead_brain_coral_fan",
            "test:blocks/wall_lamp",
            "test:blocks/lamp",
            "minecraft:blocks/cobblestone_wall",
        ]
        .map(|id| (id.to_owned(), json!({"pools": []})))
        .into_iter()
        .collect(),
    );
    let table = |state| items.block_loot_table(&registry, BlockStateId(state));
    assert_eq!(table(1).as_deref(), Some("minecraft:blocks/torch"));
    assert_eq!(table(2).as_deref(), Some("minecraft:blocks/oak_sign"));
    assert_eq!(table(3).as_deref(), Some("minecraft:blocks/skeleton_skull"));
    assert_eq!(
        table(4).as_deref(),
        Some("minecraft:blocks/dead_brain_coral_fan")
    );
    // A table of its own wins over the standing block's.
    assert_eq!(table(5).as_deref(), Some("test:blocks/wall_lamp"));
    assert_eq!(
        table(6).as_deref(),
        Some("minecraft:blocks/cobblestone_wall")
    );
    assert_eq!(table(0), None);
}

#[test]
fn content_mod_blocks_keep_their_namespace_in_loot_table_ids() {
    let facts = br#"{"defaults":{"minecraft:air":0,"loot_repro:glowing_amethyst":1},
        "states":[
        ["air",true,false,"","minecraft:air"],
        ["amethyst",false,false,"","loot_repro:glowing_amethyst"]
    ]}"#;
    let registry = BlockRegistry::from_facts_json(&facts[..]).unwrap();
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new(
        [(
            "loot_repro:blocks/glowing_amethyst".to_owned(),
            json!({"pools": []}),
        )]
        .into_iter()
        .collect(),
    );

    assert_eq!(
        items
            .block_loot_table(&registry, BlockStateId(1))
            .as_deref(),
        Some("loot_repro:blocks/glowing_amethyst")
    );
}
