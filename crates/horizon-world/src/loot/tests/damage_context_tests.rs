use super::*;

fn data() -> LootData {
    let root = std::env::temp_dir().join(format!("loot-damage-context-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let files = [
        (
            "items.json",
            r#"{"minecraft:diamond_sword": {}, "minecraft:shield": {}}"#,
        ),
        (
            "data/minecraft/loot_table/test.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        ),
        (
            "data/minecraft/enchantment/test_drop.json",
            r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                "slots":["mainhand"],
                "effects":{"minecraft:equipment_drops":[
                  {"effect":{"type":"minecraft:add","value":0.5},"enchanted":"attacker",
                   "requirements":{"type":"minecraft:location_check",
                     "predicate":{"position":{"y":{"min":60.0}}}}},
                  {"effect":{"type":"minecraft:add","value":0.25},"enchanted":"attacker",
                   "requirements":{"type":"minecraft:random_chance",
                     "chance":{"type":"minecraft:enchantment_level",
                       "amount":{"type":"minecraft:linear","base":0.0,"per_level_above_first":0.5}}}}
                ]}}"#,
        ),
        (
            "data/minecraft/enchantment/test_drop_offhand.json",
            r#"{"supported_items":"minecraft:shield","max_level":3,
                "slots":["offhand"],
                "effects":{"minecraft:equipment_drops":[
                  {"effect":{"type":"minecraft:add","value":0.125},"enchanted":"attacker",
                   "requirements":{"type":"minecraft:random_chance",
                     "chance":{"type":"minecraft:enchantment_level",
                       "amount":{"type":"minecraft:linear","base":0.0,"per_level_above_first":0.5}}}}
                ]}}"#,
        ),
        (
            "data/minecraft/enchantment/test_scale.json",
            r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                "slots":["mainhand"],
                "effects":{"minecraft:equipment_drops":[
                  {"effect":{"type":"minecraft:all_of","effects":[
                     {"type":"minecraft:multiply","factor":0.5},
                     {"type":"minecraft:exponential","base":0.5,
                      "exponent":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}]},
                   "enchanted":"victim"},
                  {"effect":{"type":"minecraft:remove_binomial",
                     "chance":{"type":"minecraft:lookup","values":[0.0,0.0],"fallback":1.0}},
                   "enchanted":"victim"}
                ]}}"#,
        ),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    data
}

fn chance(data: &LootData, origin: Option<[f64; 3]>) -> f32 {
    // The sword's enchantment is level 3 (its linear amount is
    // 0 + 0.5 * 2 = 1.0, always passing); the offhand's is level 1
    // (amount 0, never passing). A level read of 0 would fail the
    // sword's effect too, so the totals pin the per-effect level.
    let mut sword = LootStack::new("minecraft:diamond_sword");
    sword.enchantments = vec![("minecraft:test_drop".to_owned(), 3)];
    let mut shield = LootStack::new("minecraft:shield");
    shield.enchantments = vec![("minecraft:test_drop_offhand".to_owned(), 1)];
    let mut attacker = LootEntity::new("minecraft:player");
    attacker.equipment = vec![
        ("mainhand".to_owned(), sword),
        ("offhand".to_owned(), shield),
    ];
    let params = EntityLootParams {
        this: LootEntity::new("minecraft:zombie"),
        damage: Some(LootDamage {
            kind: "minecraft:player_attack".to_owned(),
            source: Some(attacker),
            direct: None,
            is_direct: Some(false),
        }),
        origin,
        ..Default::default()
    };
    data.equipment_drop_chance(&params, 0.0, &mut LegacyRandom::new(0))
}

/// At a high origin the location-gated add lands and the
/// `enchantment_level` chance (amount 1.0 at any level) always passes;
/// low or absent, only the chance add lands.
#[test]
fn equipment_drops_read_origin_and_the_effects_level() {
    let data = data();
    assert_eq!(chance(&data, Some([0.5, 64.0, 0.5])), 0.75);
    assert_eq!(chance(&data, Some([0.5, 0.0, 0.5])), 0.25);
    assert_eq!(chance(&data, None), 0.25);
    // Halved by `multiply`, then times 0.5 to the power of the level. At level 3 the
    // binomial removes a whole one for the fraction that is left.
    let scaled = |level| {
        let mut sword = LootStack::new("minecraft:diamond_sword");
        sword.enchantments = vec![("minecraft:test_scale".to_owned(), level)];
        let mut zombie = LootEntity::new("minecraft:zombie");
        zombie.equipment = vec![("mainhand".to_owned(), sword)];
        let params = EntityLootParams {
            this: zombie,
            ..Default::default()
        };
        data.equipment_drop_chance(&params, 1.0, &mut LegacyRandom::new(0))
    };
    assert_eq!(scaled(2), 0.125);
    assert_eq!(scaled(3), 0.0625 - 1.0);
}

/// `Identifier.parse` reads an id without a namespace as Minecraft's, in the effects that
/// decide a mob's drops too.
#[test]
fn drop_effects_with_short_names_count() {
    let root = std::env::temp_dir().join(format!("loot-short-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let files = [
        ("items.json", r#"{"minecraft:diamond_sword": {}}"#),
        (
            "data/minecraft/loot_table/test.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        ),
        (
            "data/minecraft/enchantment/test_drop.json",
            r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                "slots":["mainhand"],
                "effects":{"prevent_equipment_drop":{},"equipment_drops":[
                  {"effect":{"type":"add","value":0.5},"enchanted":"attacker",
                   "requirements":{"type":"entity_properties","entity":"this",
                     "predicate":{"entity_type":"zombie"}}}
                ]}}"#,
        ),
    ];
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    }
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(chance(&data, None), 0.5);
    let mut sword = LootStack::new("minecraft:diamond_sword");
    sword.enchantments = vec![("minecraft:test_drop".to_owned(), 1)];
    assert!(data.prevents_equipment_drop(&sword));
}

/// A `time_check` bound of `enchantment_level` in an equipment-drop
/// requirement reads the effect's level: 5 at level 3, not 0.
#[test]
fn a_time_bound_reads_the_enchantment_level() {
    let root = std::env::temp_dir().join(format!("loot-time-level-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let files = [
        ("items.json", r#"{"minecraft:diamond_sword": {}}"#),
        (
            "data/minecraft/loot_table/test.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
        ),
        (
            "data/minecraft/enchantment/test_drop.json",
            r#"{"supported_items":"minecraft:diamond_sword","max_level":3,
                "slots":["mainhand"],
                "effects":{"minecraft:equipment_drops":[
                  {"effect":{"type":"minecraft:add","value":0.5},"enchanted":"attacker",
                   "requirements":{"type":"minecraft:time_check","clock":"minecraft:overworld",
                     "value":{"min":{"type":"minecraft:enchantment_level",
                       "amount":{"type":"minecraft:linear","base":1.0,"per_level_above_first":2.0}}}}}
                ]}}"#,
        ),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    let at = |time: i64| {
        let place = LootPlace {
            level: Some(LootLevel {
                clocks: vec![("minecraft:overworld".to_owned(), time)],
                ..LootLevel::default()
            }),
            ..LootPlace::default()
        };
        with_native_loot_place(place, || chance(&data, None))
    };
    assert_eq!(at(3), 0.0, "before the bound");
    assert_eq!(at(5), 0.5, "at the bound");
}

#[test]
fn damage_source_properties_match_damage_type_holder_sets() {
    let root = std::env::temp_dir().join(format!("loot-damage-holder-sets-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("items.json"), r#"{"minecraft:apple": {}}"#).unwrap();
    let tag_dir = root.join("data/minecraft/tags/damage_type");
    std::fs::create_dir_all(&tag_dir).unwrap();
    std::fs::write(
        tag_dir.join("is_projectile.json"),
        r#"{"values":["minecraft:arrow"]}"#,
    )
    .unwrap();
    let tables = root.join("data/test/loot_table");
    std::fs::create_dir_all(&tables).unwrap();
    let cases = [
        (
            serde_json::json!(["minecraft:arrow", "minecraft:in_fire"]),
            true,
            true,
        ),
        (
            serde_json::json!(["minecraft:arrow", "minecraft:in_fire"]),
            false,
            false,
        ),
        (
            serde_json::json!(["minecraft:fall", "minecraft:in_fire"]),
            false,
            true,
        ),
        (serde_json::json!("arrow"), true, true),
        (serde_json::json!("minecraft:arrow"), true, true),
        (serde_json::json!("minecraft:fall"), false, true),
        (serde_json::json!("#minecraft:is_projectile"), true, true),
        (serde_json::json!("#is_projectile"), true, true),
        (serde_json::json!("#minecraft:is_projectile"), false, false),
    ];
    for (i, (id, expected, _)) in cases.iter().enumerate() {
        let table = serde_json::json!({
            "pools": [{"rolls": 1, "condition": [{
                "type": "minecraft:damage_source_properties",
                "predicate": {"tags": [{"id": id, "expected": expected}]}
            }], "entries": [{"type": "minecraft:item", "name": "minecraft:apple"}]}]
        });
        std::fs::write(tables.join(format!("damage_{i}.json")), table.to_string()).unwrap();
    }
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    let params = EntityLootParams {
        this: LootEntity::new("minecraft:pig"),
        damage: Some(LootDamage {
            kind: "minecraft:arrow".into(),
            source: None,
            direct: None,
            is_direct: Some(true),
        }),
        ..Default::default()
    };
    for (i, (id, expected, want)) in cases.iter().enumerate() {
        let mut rng = LegacyRandom::new(7);
        let dropped = data.roll_entity(&format!("test:damage_{i}"), &mut rng, &params);
        assert_eq!(
            dropped.len(),
            usize::from(*want),
            "{id}, expected {expected}"
        );
    }
}

#[test]
fn damage_source_is_direct_checks_entity_identity() {
    let root = std::env::temp_dir().join(format!("loot-damage-is-direct-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let files = [
        ("items.json", r#"{"minecraft:apple": {}}"#),
        (
            "data/test/loot_table/direct_check.json",
            r#"{"pools":[{"rolls":1,"condition":[{"type":"minecraft:damage_source_properties","predicate":{"is_direct":true}}],"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]}]}"#,
        ),
    ];
    write_test_pack(&root, &files);
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    let roll = |damage: LootDamage| {
        let params = EntityLootParams {
            this: LootEntity::new("minecraft:pig"),
            damage: Some(damage),
            ..Default::default()
        };
        let mut rng = horizon_core::random::LegacyRandom::new(7);
        data.roll_entity("test:direct_check", &mut rng, &params)
    };
    // Two distinct entities of the same type are NOT direct.
    assert!(
        roll(LootDamage {
            kind: "minecraft:mob_attack".into(),
            source: Some(LootEntity::new("minecraft:zombie")),
            direct: Some(LootEntity::new("minecraft:zombie")),
            is_direct: Some(false),
        })
        .is_empty()
    );
    // Same entity IS direct.
    assert_eq!(
        roll(LootDamage {
            kind: "minecraft:mob_attack".into(),
            source: Some(LootEntity::new("minecraft:zombie")),
            direct: Some(LootEntity::new("minecraft:zombie")),
            is_direct: Some(true),
        })
        .len(),
        1
    );
    // Two absent entities count as direct.
    assert_eq!(
        roll(LootDamage {
            kind: "minecraft:generic".into(),
            source: None,
            direct: None,
            is_direct: Some(true),
        })
        .len(),
        1
    );
}
