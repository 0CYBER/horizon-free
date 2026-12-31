use super::*;
use crate::enchant::loader::parse_entry;
use horizon_core::random::RandomSource;

#[test]
fn unfiltered_value_bounds_are_tight_for_deterministic_effects_and_widen_random_ones() {
    let component = "minecraft:trident_spin_attack_strength";
    let fixed = json!({"effects":{"minecraft:trident_spin_attack_strength":{
        "type":"minecraft:all_of","effects":[
            {"type":"minecraft:set","value":{"type":"minecraft:linear","base":1.5,"per_level_above_first":0.75}},
            {"type":"minecraft:add","value":0.5}
        ]
    }}});
    let random_effect = json!({"effects":{"minecraft:trident_spin_attack_strength":{
        "type":"minecraft:all_of","effects":[
            {"type":"minecraft:set","value":4.0},
            {"type":"minecraft:remove_binomial","chance":0.5}
        ]
    }}});
    let data = Enchantments::default()
        .with_entries([("test:fixed", &fixed), ("test:random", &random_effect)])
        .unwrap()
        .unwrap();
    let mut stack = ItemStack::new("minecraft:trident", 1);
    stack
        .data_mut()
        .enchantments
        .extend([("test:fixed".into(), 3)]);
    assert_eq!(
        data.modify_unfiltered_value_bounds(&stack, component, 0.0),
        (3.5, 3.5)
    );
    let mut stack = ItemStack::new("minecraft:trident", 1);
    stack
        .data_mut()
        .enchantments
        .extend([("test:random".into(), 1)]);
    let (lo, hi) = data.modify_unfiltered_value_bounds(&stack, component, 0.0);
    assert!(lo <= 0.0 && hi >= 4.0, "{lo}..={hi}");
}

#[test]
fn level_value_clamping_uses_the_lower_bound_first() {
    let value = |min, max| json!({"type":"minecraft:clamped", "value":3.0, "min":min, "max":max});
    assert_eq!(level_value(&value(4.0, 5.0), 1), 4.0);
    assert_eq!(level_value(&value(1.0, 2.0), 1), 2.0);
    // Vanilla's codec rejects inverted bounds. If one arrives anyway, the
    // evaluator follows the comparison order without panicking.
    assert_eq!(level_value(&value(4.0, 2.0), 1), 4.0);
}

#[test]
fn entity_filtered_values_draw_requirements_and_effects_from_their_owners() {
    use horizon_core::random::{EntityRandom, LevelRandom};

    let component = "minecraft:projectile_count";
    // Seed 42 draws about 0.728 and 0.055. Both requirements pass in this
    // order, but the removal requirement would fail if checked first.
    let add = json!({"effects":{component:[{
        "requirements":{"condition":"minecraft:random_chance","chance":0.8},
        "effect":{"type":"minecraft:add","value":2}
    }]}});
    let remove = json!({"effects":{component:[{
        "requirements":{"condition":"minecraft:random_chance","chance":0.1},
        "effect":{"type":"minecraft:remove_binomial","chance":1.0}
    }]}});
    let enchantments = Enchantments::default()
        .with_entries([("test:add", &add), ("test:remove", &remove)])
        .unwrap()
        .unwrap();
    let mut stack = ItemStack::new("minecraft:crossbow", 1);
    stack.data_mut().enchantments.extend([
        ("test:add".into(), 1),
        ("test:unresolved".into(), 1),
        ("test:remove".into(), 1),
    ]);
    let mut level = LevelRandom::for_level(LegacyRandom::new(42));
    let mut entity = EntityRandom::own(LegacyRandom::new(17));
    assert_eq!(
        enchantments.modify_entity_value(
            &stack,
            component,
            &EffectContext::default(),
            &mut level,
            &mut entity,
            3.0,
        ),
        0.0
    );
    let mut expected_level = LegacyRandom::new(42);
    for _ in 0..2 {
        expected_level.next_float();
    }
    let mut expected_entity = LegacyRandom::new(17);
    for _ in 0..5 {
        expected_entity.next_float();
    }
    assert_eq!(level.state(), expected_level.state());
    assert_eq!(entity.state(), expected_entity.state());
}

/// `EnchantmentHelper.processAmmoUse`: the weapon's `ammo_use` effects
/// run over the amount with the ammo as the tool, read back as an int:
/// Infinity's set-0 for plain arrows only, a fraction under 1 truncates
/// to using none, a set 2 uses two, and a negative set stays negative
/// (a negative half truncates toward zero to using none).
#[test]
fn ammo_use_is_evaluated_as_an_int_amount() {
    let infinity_like = json!({"effects":{"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": 0.0},
        "requirements": {
            "type": "minecraft:match_tool",
            "predicate": {"items": "minecraft:arrow"}
        }
    }]}});
    let half = json!({"effects":{"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": 0.5}
    }]}});
    let two = json!({"effects":{"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": 2.0}
    }]}});
    let negative = json!({"effects":{"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": -2.0}
    }]}});
    let negative_half = json!({"effects":{"minecraft:ammo_use":[{
        "effect": {"type": "minecraft:set", "value": -0.5}
    }]}});
    let enchantments = Enchantments::default()
        .with_entries([
            ("test:free_plain", &infinity_like),
            ("test:half", &half),
            ("test:two", &two),
            ("test:negative", &negative),
            ("test:negative_half", &negative_half),
        ])
        .unwrap()
        .unwrap();
    let items = Items::empty();
    let arrow = ItemStack::new("minecraft:arrow", 1);
    let spectral = ItemStack::new("minecraft:spectral_arrow", 1);
    let mut random = LegacyRandom::new(42);
    let mut bow = ItemStack::new("minecraft:bow", 1);
    assert_eq!(
        enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
        1,
        "no ammo_use enchantment uses the amount"
    );
    bow.data_mut()
        .enchantments
        .push(("test:free_plain".into(), 1));
    assert_eq!(
        enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
        0,
        "Infinity frees the plain arrow it names"
    );
    assert_eq!(
        enchantments.process_ammo_use(&bow, &spectral, &items, &mut random, 1),
        1,
        "another arrow kind still uses one"
    );
    bow.data_mut().enchantments.clear();
    bow.data_mut().enchantments.push(("test:half".into(), 1));
    assert_eq!(
        enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
        0,
        "0.5 truncates to using none"
    );
    bow.data_mut().enchantments.clear();
    bow.data_mut().enchantments.push(("test:two".into(), 1));
    assert_eq!(
        enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
        2
    );
    bow.data_mut().enchantments.clear();
    bow.data_mut()
        .enchantments
        .push(("test:negative".into(), 1));
    assert_eq!(
        enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
        -2,
        "a negative amount stays negative, for split to grow the stack"
    );
    bow.data_mut().enchantments.clear();
    bow.data_mut()
        .enchantments
        .push(("test:negative_half".into(), 1));
    assert_eq!(
        enchantments.process_ammo_use(&bow, &arrow, &items, &mut random, 1),
        0,
        "-0.5 truncates toward zero, like intValue"
    );
}

#[test]
fn unfiltered_value_effects_use_the_level_on_the_stack() {
    let component = "minecraft:trident_spin_attack_strength";
    let definition = json!({"effects":{component:{
        "type":"minecraft:add","value":{"type":"minecraft:linear","base":1.5,"per_level_above_first":0.75}
    }}});
    let id = "test:spin";
    let enchantments = Enchantments::default()
        .with_entries([(id, &definition)])
        .unwrap()
        .unwrap();
    let mut stack = ItemStack::new("minecraft:trident", 1);
    stack.data_mut().enchantments.push((id.into(), 4));
    let mut random = horizon_core::random::EntityRandom::own(LegacyRandom::new(17));
    assert_eq!(
        enchantments.modify_unfiltered_value(&stack, component, &mut random, 0.0),
        3.75
    );
}

#[test]
fn level_indexed_components_use_the_highest_provider_and_clamp_to_its_last_entry() {
    let component = "minecraft:trident_sound";
    let lower = json!({"effects":{component:["minecraft:item.trident.throw"]}});
    let higher = json!({"effects":{component:["minecraft:item.trident.riptide_1","minecraft:item.trident.riptide_2"]}});
    let enchantments = Enchantments::default()
        .with_entries([("test:lower", &lower), ("test:higher", &higher)])
        .unwrap()
        .unwrap();
    let mut stack = ItemStack::new("minecraft:trident", 1);
    stack.data_mut().enchantments.extend([
        ("minecraft:unrelated".into(), 255),
        ("test:lower".into(), 2),
        ("test:higher".into(), 3),
    ]);
    assert_eq!(
        enchantments
            .pick_highest_level(&stack, component)
            .and_then(Value::as_str),
        Some("minecraft:item.trident.riptide_2")
    );
}

#[test]
fn custom_damage_output_is_bounded_before_builtin_nodes() {
    let node = DamageValueEffect::resolve(
        &json!({"type":"minecraft:all_of", "effects":[
            {"type":"test:damage"}, {"type":"minecraft:remove_binomial","chance":0},
            {"type":"minecraft:add","value":2}
        ]}),
        &["test:damage".into()],
    )
    .unwrap();
    for (output, expected) in [
        (f32::NAN, 9.0),
        (f32::INFINITY, 1026.0),
        (f32::NEG_INFINITY, 2.0),
        (-1.0, 2.0),
        (f32::MAX, 1026.0),
    ] {
        assert_eq!(
            node.apply(1, &mut LegacyRandom::new(0), 7.0, &mut |_, _, _, _| output),
            expected
        );
    }
}

#[test]
fn synced_unknown_damage_retains_enchantment_definition() {
    let definition = json!({"description":"Remote", "effects":{"minecraft:damage":[
        {"effect":{"type":"remote:damage"}}
    ]}});
    let table = sample()
        .with_entries([("remote:enchantment", &definition)])
        .unwrap()
        .unwrap();
    assert!(table.get("remote:enchantment").is_some());
}

#[test]
fn parse_entry_retains_description_component() {
    let literal_def = json!({
        "description": {"text": "Drill", "color": "gold"},
        "max_level": 3,
        "supported_items": "minecraft:diamond_pickaxe",
        "weight": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "anvil_cost": 1,
        "slots": ["mainhand"],
        "effects": {}
    });
    let translated_def = json!({
        "description": {"translate": "enchantment.example.frost"},
        "max_level": 2,
        "supported_items": "minecraft:diamond_sword",
        "weight": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "anvil_cost": 1,
        "slots": ["mainhand"],
        "effects": {}
    });
    let table = sample()
        .with_entries([
            ("fixture:drill", &literal_def),
            ("fixture:frost", &translated_def),
        ])
        .unwrap()
        .unwrap();
    let drill = table.get("fixture:drill").unwrap();
    assert_eq!(drill.description, "Drill");
    assert_eq!(drill.description_text.plain(), "Drill");
    assert_eq!(drill.description_text.component()["color"], json!("gold"));
    let frost = table.get("fixture:frost").unwrap();
    assert_eq!(frost.description_key, "enchantment.example.frost");
    assert_eq!(
        frost.description_text.component()["translate"],
        json!("enchantment.example.frost")
    );
}

#[test]
fn legacy_value_types_remain_noops() {
    for kind in ["minecraft:unknown", "add", ""] {
        let node = DamageValueEffect::resolve(&json!({"type":kind}), &[]).unwrap();
        assert_eq!(
            node.apply(1, &mut LegacyRandom::new(0), 7.0, &mut |_, _, _, _| panic!(
                "not custom"
            )),
            7.0
        );
    }
}

#[test]
fn custom_damage_nodes_compose_with_vanilla_in_order() {
    let mut enchantments = sample();
    let node = json!({"type":"minecraft:all_of", "effects":[
        {"type":"minecraft:add", "value":2},
        {"type":"test:scale", "factor":3},
        {"type":"minecraft:all_of", "effects":[
            {"type":"test:offset", "value":4},
            {"type":"minecraft:multiply", "factor":2}
        ]}
    ]});
    let compiled =
        DamageValueEffect::resolve(&node, &["test:scale".into(), "test:offset".into()]).unwrap();
    enchantments
        .custom_damage
        .insert("minecraft:sharpness".into(), vec![compiled]);
    let index = enchantments.index["minecraft:sharpness"];
    enchantments.list[index].effects = json!({"minecraft:damage":[{"effect":node}]});
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.data_mut().enchantments = vec![("minecraft:sharpness".into(), 2)];
    let mut calls = Vec::new();
    let result = enchantments.modify_damage(
        &stack.all_enchantments(),
        &EffectContext::default(),
        &mut LegacyRandom::new(0),
        5.0,
        &mut |slot, config, level, value| {
            calls.push((slot, level, value));
            let config = horizon_core::json_nbt::tag_to_json(config).unwrap();
            match slot {
                0 => value * config["factor"].as_f64().unwrap() as f32,
                1 => value + config["value"].as_f64().unwrap() as f32,
                _ => panic!("unresolved slot"),
            }
        },
    );
    // ((5 + 2) * 3 + 4) * 2, including both nested custom nodes.
    assert_eq!(result, 50.0);
    assert_eq!(calls, [(0, 2, 7.0), (1, 2, 21.0)]);
}

#[test]
fn custom_damage_requirements_skip_callbacks_and_keep_random_order() {
    let mut enchantments = sample();
    let effect = json!({"type":"test:damage"});
    enchantments.custom_damage.insert(
        "minecraft:sharpness".into(),
        vec![DamageValueEffect::resolve(&effect, &["test:damage".into()]).unwrap()],
    );
    let index = enchantments.index["minecraft:sharpness"];
    enchantments.list[index].effects = json!({"minecraft:damage":[{
        "effect":effect, "requirements":{"condition":"minecraft:random_chance", "chance":0.0}
    }]});
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.data_mut().enchantments = vec![("minecraft:sharpness".into(), 1)];
    let mut random = LegacyRandom::new(42);
    let value = enchantments.modify_damage(
        &stack.all_enchantments(),
        &EffectContext::default(),
        &mut random,
        7.0,
        &mut |_, _, _, _| panic!("a refused node must not run"),
    );
    assert_eq!(value, 7.0);
    // java.util.Random(42): nextFloat for the condition, then nextInt.
    assert_eq!(random.next_int(), 234_785_527);
}

#[test]
fn unknown_custom_damage_is_refused_with_its_identifier() {
    let node = json!({"type":"minecraft:all_of", "effects":[{"type":"missing:damage"}]});
    assert_eq!(
        DamageValueEffect::resolve(&node, &[]).err().unwrap(),
        "unknown enchantment damage value effect missing:damage"
    );
}

#[test]
fn damage_without_custom_nodes_preserves_vanilla_values_and_random() {
    let enchantments = sample();
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    let mut calls = 0;
    for (levels, expected) in [
        (vec![], 7.0),
        (vec![("minecraft:sharpness".into(), 3)], 9.0),
        (vec![("minecraft:smite".into(), 2)], 12.0),
    ] {
        stack.data_mut().enchantments = levels;
        let context = EffectContext {
            this: Some("minecraft:zombie"),
            ..Default::default()
        };
        let mut random = LegacyRandom::new(42);
        assert_eq!(
            enchantments.modify_damage(
                &stack.all_enchantments(),
                &context,
                &mut random,
                7.0,
                &mut |_, _, _, value| {
                    calls += 1;
                    value
                }
            ),
            expected
        );
        assert_eq!(random.next_int(), -1_170_105_035);
    }
    assert_eq!(calls, 0);
}

#[test]
fn world_pack_definitions_join_catalog_in_overlay_priority() {
    let root = std::env::temp_dir().join(format!(
        "horizon-enchantment-overlay-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let write = |path: &str, value: &Value| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        std::fs::read(path).unwrap()
    };
    let definition = |description: &str, max_level| {
        json!({
            "description": description, "supported_items": "minecraft:diamond_sword",
            "weight": 1, "max_level": max_level,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1, "slots": ["mainhand"],
            "effects": {"minecraft:damage": [{"effect": {"type": "minecraft:add", "value": 2.0}}]}
        })
    };
    write(
        "data/minecraft/enchantment/mending.json",
        &definition("Vanilla retained", 1),
    );
    write(
        "data/minecraft/enchantment/sharpness.json",
        &definition("Vanilla base", 5),
    );
    write(
        "data/minecraft/tags/enchantment/fixture.json",
        &json!({"values": ["minecraft:mending"]}),
    );
    write(
        "data/minecraft/tags/damage_type/fixture.json",
        &json!({"values": ["minecraft:generic"]}),
    );
    write(
        "data/minecraft/tags/entity_type/fixture.json",
        &json!({"values": ["minecraft:pig"]}),
    );
    let custom = write(
        "packs/custom/data/wpenchant/enchantment/loaded.json",
        &definition("Custom loaded", 1),
    );
    let low = write(
        "packs/low/data/minecraft/enchantment/sharpness.json",
        &definition("Lower override", 2),
    );
    let high = write(
        "packs/high/data/minecraft/enchantment/sharpness.json",
        &definition("Higher override", 3),
    );
    let tag = write(
        "packs/custom/data/wpenchant/tags/enchantment/fixture.json",
        &json!({"values": ["wpenchant:loaded"]}),
    );
    let files = vec![
        ("enchantment/wpenchant:loaded".to_owned(), vec![custom]),
        (
            "enchantment/minecraft:sharpness".to_owned(),
            vec![low, high],
        ),
        ("tags/wpenchant:enchantment/fixture".to_owned(), vec![tag]),
    ];
    write("items.json", &json!({}));
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let base = Enchantments::load(&root, &defaults).unwrap();
    let loaded = Enchantments::load_with(
        &root,
        &horizon_world::loot::PackOverlay {
            files: &files,
            ..horizon_world::loot::PackOverlay::NONE
        },
        &defaults,
    )
    .unwrap();
    assert_eq!(
        loaded.get("minecraft:mending").unwrap().description,
        "Vanilla retained"
    );
    assert_eq!(loaded.damage_tags, base.damage_tags);
    assert_eq!(loaded.entity_tags, base.entity_tags);
    assert_eq!(
        loaded.tag("minecraft:fixture"),
        base.tag("minecraft:fixture")
    );
    assert!(loaded.in_tag("wpenchant:fixture", "wpenchant:loaded"));
    assert!(loaded.get("wpenchant:missing").is_none());
    let custom = loaded
        .get("wpenchant:loaded")
        .expect("actual overlay definition must enter the catalog");
    assert_eq!(custom.description, "Custom loaded");
    assert_eq!(custom.max_level, 1);
    assert_eq!(
        loaded.get("minecraft:sharpness").unwrap().description,
        "Higher override"
    );
    assert_eq!(loaded.get("minecraft:sharpness").unwrap().max_level, 3);
    assert_eq!(
        loaded.modify_value_with(
            "wpenchant:loaded",
            1,
            "minecraft:damage",
            &EffectContext::default(),
            &mut LegacyRandom::new(0),
            1.0
        ),
        3.0
    );
    assert!(
        Enchantments::load(&root, &defaults)
            .unwrap()
            .get("wpenchant:loaded")
            .is_none()
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// A content mod's enchantments (`data/<ns>/enchantment/`, copied into the
/// resource root beside vanilla's) join the catalog with their own tags and
/// English names, nested files keep their path, and a world's pack still
/// replaces one.
#[test]
fn mod_namespace_definitions_join_catalog() {
    let root = std::env::temp_dir().join(format!(
        "horizon-enchantment-mods-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let write = |path: &str, value: &Value| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        std::fs::read(path).unwrap()
    };
    std::fs::create_dir_all(root.join("data/harvestmod/enchantment/tools")).unwrap();
    std::fs::write(
        root.join("data/harvestmod/enchantment/tools/broken.json"),
        b"{",
    )
    .unwrap();
    let definition = |description: Value, max_level| {
        json!({
            "description": description, "supported_items": "minecraft:diamond_hoe",
            "weight": 1, "max_level": max_level,
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0},
            "anvil_cost": 1, "slots": ["mainhand"],
            "exclusive_set": "#harvestmod:exclusive/area"
        })
    };
    write(
        "data/minecraft/enchantment/mending.json",
        &json!({"description": "Mending", "supported_items": "minecraft:diamond_hoe",
            "max_level": 1, "weight": 2, "anvil_cost": 4, "slots": ["any"],
            "min_cost": {"base": 1, "per_level_above_first": 0},
            "max_cost": {"base": 1, "per_level_above_first": 0}}),
    );
    write(
        "data/harvestmod/enchantment/scythe.json",
        &definition(json!({"translate": "enchantment.harvestmod.scythe"}), 3),
    );
    write(
        "data/harvestmod/enchantment/tools/sweep.json",
        &definition(json!("Sweep"), 1),
    );
    write(
        "data/harvestmod/tags/enchantment/exclusive/area.json",
        &json!({"values": ["harvestmod:scythe", "harvestmod:tools/sweep"]}),
    );
    write(
        "data/minecraft/tags/enchantment/in_enchanting_table.json",
        &json!({"values": ["minecraft:mending", "harvestmod:scythe"]}),
    );
    write(
        "assets/harvestmod/lang/en_us.json",
        &json!({"enchantment.harvestmod.scythe": "Scythe", "item.harvestmod.x": "X"}),
    );
    write("items.json", &json!({}));
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loaded = Enchantments::load(&root, &defaults).unwrap();
    let scythe = loaded
        .get("harvestmod:scythe")
        .expect("a mod's own enchantment must enter the catalog");
    assert_eq!(scythe.description, "Scythe");
    assert_eq!(scythe.max_level, 3);
    assert!(scythe.exclusive.contains("harvestmod:tools/sweep"));
    assert_eq!(
        loaded.get("harvestmod:tools/sweep").unwrap().description,
        "Sweep"
    );
    assert!(loaded.in_tag("harvestmod:exclusive/area", "harvestmod:scythe"));
    assert!(loaded.in_tag("minecraft:in_enchanting_table", "harvestmod:scythe"));
    assert!(loaded.get("minecraft:mending").is_some());
    assert!(loaded.get("minecraft:scythe").is_none());
    assert!(loaded.get("harvestmod:tools/broken").is_none());

    // A world's pack replaces the mod's definition for its id.
    let pack = write(
        "packs/p/data/harvestmod/enchantment/scythe.json",
        &definition(json!("Pack scythe"), 5),
    );
    let files = vec![("enchantment/harvestmod:scythe".to_owned(), vec![pack])];
    let packed = Enchantments::load_with(
        &root,
        &horizon_world::loot::PackOverlay::new(&files),
        &defaults,
    )
    .unwrap();
    let scythe = packed.get("harvestmod:scythe").unwrap();
    assert_eq!(scythe.description, "Pack scythe");
    assert_eq!(scythe.max_level, 5);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_payloads_are_retained_and_invalid_definitions_refused() {
    let tags = HashMap::new();
    let lang = HashMap::new();
    let definition = json!({"effects":{"minecraft:post_attack":[
        {"effect":{"type":"minecraft:ignite","duration":4}},
        {"effect":{"type":"example:charge","amount":42}}
    ]}});
    let entry = parse_entry("example:charge", &definition, &tags, &lang).unwrap();
    assert!(!entry.native_post_attack.contains_key(&0));
    let payload = &entry.native_post_attack[&1];
    assert_eq!(
        payload.get("amount"),
        Some(&horizon_core::nbt::Tag::Byte(42))
    );
    assert!(Arc::ptr_eq(payload, &entry.clone().native_post_attack[&1]));
    let bad = json!({"effects":{"minecraft:post_attack":[{"effect":{"type":"example:charge","bad":null}}]}});
    assert!(parse_entry("example:charge", &bad, &tags, &lang).is_err());
    let base = sample();
    let before = base.list.len();
    let error = base
        .with_entries([("example:valid", &definition), ("example:invalid", &bad)])
        .err()
        .unwrap();
    assert!(error.to_string().contains("example:invalid"));
    assert_eq!(base.list.len(), before);
    assert!(base.get("example:valid").is_none());

    let root = std::env::temp_dir().join(format!(
        "horizon-enchant-refusal-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("data/example/enchantment")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    std::fs::write(
        root.join("data/example/enchantment/invalid.json"),
        bad.to_string(),
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let error = Enchantments::load(&root, &defaults).err().unwrap();
    assert!(error.to_string().contains("example:invalid"));
    std::fs::remove_file(root.join("data/example/enchantment/invalid.json")).unwrap();
    let files = vec![(
        "enchantment/example:charge".to_owned(),
        vec![serde_json::to_vec(&definition).unwrap()],
    )];
    let overlay = horizon_world::loot::PackOverlay {
        files: &files,
        ..horizon_world::loot::PackOverlay::NONE
    };
    let loaded = Enchantments::load_with(&root, &overlay, &defaults).unwrap();
    assert_eq!(
        loaded.get("example:charge").unwrap().native_post_attack[&1].get("amount"),
        Some(&horizon_core::nbt::Tag::Byte(42))
    );
    let files = vec![(
        "enchantment/example:invalid".to_owned(),
        vec![serde_json::to_vec(&bad).unwrap()],
    )];
    let overlay = horizon_world::loot::PackOverlay {
        files: &files,
        ..horizon_world::loot::PackOverlay::NONE
    };
    assert!(
        Enchantments::load_with(&root, &overlay, &defaults)
            .err()
            .unwrap()
            .to_string()
            .contains("example:invalid")
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// Vanilla 26.4.1 takes the damage of a fall off in the harness group
/// `enchantment short names`.
#[test]
fn an_enchantment_with_short_names_has_its_effect() {
    let cost = json!({"base": 1, "per_level_above_first": 0});
    let guard = json!({"description": "Guard", "supported_items": "minecraft:iron_boots",
        "weight": 1, "max_level": 1, "min_cost": cost, "max_cost": cost, "anvil_cost": 1,
        "slots": ["armor"], "effects": {"damage_protection": [{
            "effect": {"type": "add", "value": 5},
            "requirements": {"type": "damage_source_properties",
                "predicate": {"tags": [{"id": "#is_fall", "expected": true}]}}}]}});
    let table = sample().with_entries([("test:guard", &guard)]);
    let table = table.unwrap().unwrap();
    let protection = |damage_type| {
        let ctx = EffectContext {
            damage_type: Some(damage_type),
            ..Default::default()
        };
        let mut random = LegacyRandom::new(0);
        let part = "minecraft:damage_protection";
        table.modify_value_with("test:guard", 1, part, &ctx, &mut random, 0.0)
    };
    assert_eq!(protection("minecraft:fall"), 5.0);
    assert_eq!(protection("minecraft:lava"), 0.0);
}
