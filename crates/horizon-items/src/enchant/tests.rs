use super::*;
use crate::enchant::loader::{description_component, string_list, vanilla_providers};
#[cfg(test)]
use horizon_core::random::RandomSource;
use serde_json::json;

/// A small registry built from literal JSON matching the vanilla files.
pub fn sample() -> Enchantments {
    let defs = [
        (
            "minecraft:sharpness",
            json!({"anvil_cost":1,"description":{"translate":"enchantment.minecraft.sharpness"},"exclusive_set":"#minecraft:exclusive_set/damage","max_cost":{"base":21,"per_level_above_first":11},"max_level":5,"min_cost":{"base":1,"per_level_above_first":11},"primary_items":"#minecraft:enchantable/melee_weapon","supported_items":"#minecraft:enchantable/sharp_weapon","weight":10,"slots":["mainhand"],"effects":{"minecraft:damage":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":1.0,"per_level_above_first":0.5}}}]}}),
        ),
        (
            "minecraft:smite",
            json!({"anvil_cost":2,"exclusive_set":"#minecraft:exclusive_set/damage","max_cost":{"base":25,"per_level_above_first":8},"max_level":5,"min_cost":{"base":5,"per_level_above_first":8},"primary_items":"#minecraft:enchantable/melee_weapon","supported_items":"#minecraft:enchantable/weapon","weight":5,"effects":{"minecraft:damage":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":2.5,"per_level_above_first":2.5}},"requirements":{"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"#minecraft:sensitive_to_smite"}}}]}}),
        ),
        (
            "minecraft:unbreaking",
            json!({"anvil_cost":2,"max_cost":{"base":55,"per_level_above_first":8},"max_level":3,"min_cost":{"base":5,"per_level_above_first":8},"supported_items":"#minecraft:enchantable/durability","weight":5,"effects":{"minecraft:item_damage":[{"effect":{"type":"minecraft:remove_binomial","chance":{"type":"minecraft:fraction","denominator":{"type":"minecraft:linear","base":2.0,"per_level_above_first":1.0},"numerator":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0}}}}]}}),
        ),
        (
            "minecraft:mending",
            json!({"anvil_cost":4,"max_cost":{"base":75,"per_level_above_first":25},"max_level":1,"min_cost":{"base":25,"per_level_above_first":25},"supported_items":"#minecraft:enchantable/durability","weight":2}),
        ),
        (
            "minecraft:feather_falling",
            json!({"anvil_cost":2,"max_cost":{"base":11,"per_level_above_first":6},"max_level":4,"min_cost":{"base":5,"per_level_above_first":6},"supported_items":"#minecraft:enchantable/foot_armor","weight":5,"effects":{"minecraft:damage_protection":[{"effect":{"type":"minecraft:add","value":{"type":"minecraft:linear","base":3.0,"per_level_above_first":3.0}},"requirements":{"type":"minecraft:damage_source_properties","predicate":{"tags":[{"expected":true,"id":"#minecraft:is_fall"},{"expected":false,"id":"#minecraft:bypasses_invulnerability"}]}}}]}}),
        ),
        (
            "minecraft:binding_curse",
            json!({"anvil_cost":8,"description":{"translate":"enchantment.minecraft.binding_curse"},"effects":{"minecraft:prevent_armor_change":{}},"max_cost":{"base":50,"per_level_above_first":0},"max_level":1,"min_cost":{"base":25,"per_level_above_first":0},"slots":["armor"],"supported_items":"#minecraft:enchantable/equippable","weight":1}),
        ),
        // A data pack's own enchantment with Curse of Binding's effect under another id.
        (
            "test:clinging",
            json!({"anvil_cost":8,"description":"Clinging","effects":{"minecraft:prevent_armor_change":{}},"max_cost":{"base":50,"per_level_above_first":0},"max_level":1,"min_cost":{"base":25,"per_level_above_first":0},"slots":["armor"],"supported_items":"#minecraft:enchantable/equippable","weight":1}),
        ),
    ];
    let list: Vec<Enchantment> = defs
        .iter()
        .map(|(id, v)| Enchantment {
            id: Arc::from(*id),
            description: id.trim_start_matches("minecraft:").into(),
            description_key: v["description"]["translate"].as_str().unwrap_or("").into(),
            description_text: description_component(id, &v["description"]),
            max_level: v["max_level"].as_u64().unwrap() as u32,
            min_level: v["min_level"].as_u64().unwrap_or(1) as u32,
            weight: v["weight"].as_u64().unwrap() as u32,
            anvil_cost: v["anvil_cost"].as_u64().unwrap() as u32,
            min_cost: Cost::parse(&v["min_cost"]),
            max_cost: Cost::parse(&v["max_cost"]),
            supported: string_list(&v["supported_items"]),
            primary: v.get("primary_items").map(string_list),
            exclusive: if v["exclusive_set"].is_null() {
                HashSet::new()
            } else {
                [
                    Arc::from("minecraft:sharpness"),
                    Arc::from("minecraft:smite"),
                ]
                .into_iter()
                .collect()
            },
            slots: vec![],
            effects: v["effects"].clone(),
            native_post_attack: HashMap::new(),
        })
        .collect();
    let index = list
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.clone(), i))
        .collect();
    let pool: Vec<Arc<str>> = [
        "minecraft:feather_falling",
        "minecraft:sharpness",
        "minecraft:smite",
        "minecraft:unbreaking",
        "minecraft:mending",
    ]
    .iter()
    .map(|s| Arc::from(*s))
    .collect();
    let mut tags = HashMap::new();
    tags.insert(
        "minecraft:in_enchanting_table".to_owned(),
        pool[..4].to_vec(),
    );
    tags.insert(
        "minecraft:tooltip_order".to_owned(),
        vec![
            Arc::from("minecraft:sharpness"),
            Arc::from("minecraft:unbreaking"),
        ],
    );
    let mut entity_tags = HashMap::new();
    entity_tags.insert(
        "minecraft:sensitive_to_smite".to_owned(),
        ["minecraft:zombie".to_owned()].into_iter().collect(),
    );
    let mut damage_tags = HashMap::new();
    damage_tags.insert(
        "minecraft:is_fall".to_owned(),
        ["minecraft:fall".to_owned()].into_iter().collect(),
    );
    let mut props = HashMap::new();
    for (item, value) in [
        ("minecraft:diamond_sword", 10),
        ("minecraft:iron_sword", 14),
        ("minecraft:book", 1),
        ("minecraft:iron_boots", 9),
    ] {
        props.insert(
            Arc::from(item),
            ItemProps {
                enchantable: value,
                ..Default::default()
            },
        );
    }
    Enchantments {
        definitions: Default::default(),
        list,
        index,
        custom_damage: HashMap::new(),
        tags,
        entity_tags,
        damage_tags,
        props,
        lang: HashMap::new(),
        support_answers: Default::default(),
        primary_answers: Default::default(),
        providers: vanilla_providers(),
    }
}
pub fn sample_items() -> Items {
    let mut item_tags: HashMap<String, HashSet<String>> = HashMap::new();
    let swords = ["minecraft:diamond_sword", "minecraft:iron_sword"];
    for tag in [
        "enchantable/melee_weapon",
        "enchantable/sharp_weapon",
        "enchantable/weapon",
        "enchantable/durability",
    ] {
        item_tags.insert(
            format!("minecraft:{tag}"),
            swords.iter().map(|s| (*s).to_owned()).collect(),
        );
    }
    item_tags
        .get_mut("minecraft:enchantable/durability")
        .unwrap()
        .insert("minecraft:iron_boots".into());
    item_tags.insert(
        "minecraft:enchantable/foot_armor".into(),
        ["minecraft:iron_boots".to_owned()].into_iter().collect(),
    );
    Items::for_tests(item_tags)
}

#[test]
fn level_based_values() {
    assert_eq!(
        level_value(
            &json!({"type":"minecraft:linear","base":1.0,"per_level_above_first":0.5}),
            5
        ),
        3.0
    );
    assert_eq!(
        level_value(&json!({"type":"minecraft:levels_squared","added":1.0}), 3),
        10.0
    );
    // `Registry.byNameCodec`: a type without a namespace is `minecraft`'s.
    assert_eq!(
        level_value(&json!({"type":"levels_squared","added":1.0}), 3),
        10.0
    );
    assert_eq!(
        level_value(
            &json!({"type":"minecraft:fraction","numerator":{"type":"minecraft:linear","base":1.0,"per_level_above_first":1.0},"denominator":{"type":"minecraft:linear","base":2.0,"per_level_above_first":1.0}}),
            3
        ),
        0.75
    );
    assert_eq!(level_name(4), "IV");
    assert_eq!(
        Cost {
            base: 1,
            per_level: 11
        }
        .calculate(5),
        45
    );
}

#[test]
fn enchanting_cost_matches_vanilla_formula() {
    let e = sample();
    // Replays EnchantmentHelper.getEnchantmentCost draws by hand.
    for seed in [0i64, 1, 42, -7, 123456] {
        for bookcases in [0, 5, 15, 20] {
            let mut a = LegacyRandom::new(seed);
            let mut b = LegacyRandom::new(seed);
            let costs: Vec<i32> = (0..3)
                .map(|slot| e.enchantment_cost(&mut a, slot, bookcases, "minecraft:diamond_sword"))
                .collect();
            let bc = bookcases.min(15);
            let expect: Vec<i32> = (0..3)
                .map(|slot| {
                    let s = b.next_int_bound(8).unwrap()
                        + 1
                        + (bc >> 1)
                        + b.next_int_bound(bc + 1).unwrap();
                    match slot {
                        0 => (s / 3).max(1),
                        1 => s * 2 / 3 + 1,
                        _ => s.max(bc * 2),
                    }
                })
                .collect();
            assert_eq!(costs, expect);
            assert!(costs[2] <= 30);
        }
    }
    assert_eq!(
        e.enchantment_cost(&mut LegacyRandom::new(0), 0, 15, "minecraft:stick"),
        0
    );
}

#[test]
fn selection_respects_costs_and_exclusivity() {
    let e = sample();
    let items = sample_items();
    let pool = e.tag("minecraft:in_enchanting_table").to_vec();
    for seed in 0..200 {
        let mut r = LegacyRandom::new(seed);
        let picked = e.select(
            &items,
            &mut r,
            &ItemStack::new("minecraft:diamond_sword", 1),
            30,
            &pool,
        );
        assert!(!picked.is_empty());
        let has = |id: &str| picked.iter().any(|(p, _)| &**p == id);
        assert!(
            !(has("minecraft:sharpness") && has("minecraft:smite")),
            "{picked:?}"
        );
        assert!(!has("minecraft:feather_falling"));
        for (id, l) in &picked {
            assert!(*l >= 1 && *l <= e.get(id).unwrap().max_level);
        }
    }
    // Books accept every enchantment in the pool.
    let mut r = LegacyRandom::new(3);
    let available = e.available_results(&items, 20, "minecraft:book", &pool);
    assert!(
        available
            .iter()
            .any(|(id, _)| &**id == "minecraft:feather_falling")
    );
    assert!(
        e.select(
            &items,
            &mut r,
            &ItemStack::new("minecraft:stick", 1),
            30,
            &pool
        )
        .is_empty()
    );
}

#[test]
fn a_value_without_a_target_leaves_out_every_effect_that_asks_for_one() {
    let zombie = json!({"type":"minecraft:entity_properties","entity":"this",
        "predicate":{"minecraft:entity_type":"minecraft:zombie"}});
    let not_fire = json!({"type":"minecraft:damage_source_properties",
        "predicate":{"tags":[{"id":"#minecraft:is_fire","expected":false}]}});
    let always = json!({"type":"minecraft:random_chance","chance":1.0});
    let add = |value: f32, requirements: Value| json!({"effect":{"type":"minecraft:add","value":value},"requirements":requirements});
    let definition = json!({"effects":{"minecraft:damage":[
        {"effect":{"type":"minecraft:add","value":1.0}},
        add(2.0, always.clone()),
        add(4.0, json!({"type":"minecraft:inverted","term":zombie})),
        add(8.0, not_fire.clone()),
        add(16.0, json!({"type":"minecraft:all_of","terms":[always, not_fire]})),
        {"effect":{"type":"minecraft:multiply","factor":2.0}},
    ]}});
    let enchantments = Enchantments::default()
        .with_entries([("test:mixed", &definition)])
        .unwrap()
        .unwrap();
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.enchant("test:mixed", 1);
    let mut random = LegacyRandom::new(1);
    assert_eq!(
        enchantments.modify_value_without_target(&sword, "minecraft:damage", &mut random, 7.0),
        20.0,
        "(7 + 1 + 2) * 2"
    );
}

#[test]
fn value_effects_and_requirements() {
    let e = sample();
    let items = sample_items();
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.enchant("minecraft:sharpness", 5);
    let mut r = LegacyRandom::new(1);
    let ctx = EffectContext {
        items: Some(&items),
        this: Some("minecraft:zombie"),
        ..Default::default()
    };
    assert_eq!(
        e.modify_value(Some(&sword), "minecraft:damage", &ctx, &mut r, 0.0),
        3.0
    );
    let mut smite = ItemStack::new("minecraft:diamond_sword", 1);
    smite.enchant("minecraft:smite", 2);
    assert_eq!(
        e.modify_value(Some(&smite), "minecraft:damage", &ctx, &mut r, 0.0),
        5.0
    );
    let pig = EffectContext {
        this: Some("minecraft:pig"),
        ..ctx
    };
    assert_eq!(
        e.modify_value(Some(&smite), "minecraft:damage", &pig, &mut r, 0.0),
        0.0
    );
    let mut boots = ItemStack::new("minecraft:iron_boots", 1);
    boots.enchant("minecraft:feather_falling", 4);
    let fall = EffectContext {
        damage_type: Some("minecraft:fall"),
        ..Default::default()
    };
    assert_eq!(
        e.modify_value(
            Some(&boots),
            "minecraft:damage_protection",
            &fall,
            &mut r,
            0.0
        ),
        12.0
    );
    let lava = EffectContext {
        damage_type: Some("minecraft:lava"),
        ..Default::default()
    };
    assert_eq!(
        e.modify_value(
            Some(&boots),
            "minecraft:damage_protection",
            &lava,
            &mut r,
            0.0
        ),
        0.0
    );
    // Unbreaking III keeps about 1/4 of durability hits.
    let mut tool = ItemStack::new("minecraft:diamond_sword", 1);
    tool.enchant("minecraft:unbreaking", 3);
    let kept: f32 = (0..4000)
        .map(|_| e.modify_value(Some(&tool), "minecraft:item_damage", &ctx, &mut r, 1.0))
        .sum();
    assert!((800.0..1200.0).contains(&kept), "{kept}");
}

/// `LocationCheck.test` in enchantment requirements tests the predicate
/// at ORIGIN (the entity's position): a position bound holds inside it
/// and fails outside, an offset shifts the tested point, and no origin
/// fails. A field the place did not capture (here: dimension) fails.
#[test]
fn location_check_tests_against_the_context_origin() {
    let e = sample();
    let mut r = LegacyRandom::new(1);
    let check = |offset_x: i64| {
        json!({"type":"minecraft:location_check","offsetX":offset_x,
               "predicate":{"position":{"x":{"min":10.0,"max":20.0}}}})
    };
    let at = |origin: Option<[f64; 3]>| EffectContext {
        origin,
        ..Default::default()
    };
    assert!(e.condition(&check(0), 1, &at(Some([15.0, 64.0, 0.0])), &mut r));
    assert!(!e.condition(&check(0), 1, &at(Some([25.0, 64.0, 0.0])), &mut r));
    // The offset moves the tested point off the origin.
    assert!(e.condition(&check(15), 1, &at(Some([5.0, 64.0, 0.0])), &mut r));
    assert!(!e.condition(&check(0), 1, &at(None), &mut r));
    let dimension = json!({"type":"minecraft:location_check",
        "predicate":{"dimension":"minecraft:overworld"}});
    assert!(!e.condition(&dimension, 1, &at(Some([15.0, 64.0, 0.0])), &mut r));
    // An origin-only context captured no fluid: a fluid predicate
    // naming the empty fluid fails there (uncaptured is not empty),
    // while a place that captured the empty fluid matches it.
    let empty_fluid = json!({"type":"minecraft:location_check",
        "predicate":{"fluid":{"fluids":"minecraft:empty"}}});
    assert!(
        !e.condition(&empty_fluid, 1, &at(Some([15.0, 64.0, 0.0])), &mut r),
        "origin-only context must not match the empty fluid"
    );
    let captured_empty = horizon_world::loot::LootPlace {
        origin: Some([15.0, 64.0, 0.0]),
        fluid: Some("minecraft:empty".to_owned()),
        fluid_captured: true,
        ..Default::default()
    };
    let in_place = EffectContext {
        origin: Some([15.0, 64.0, 0.0]),
        place: Some(&captured_empty),
        ..Default::default()
    };
    assert!(e.condition(&empty_fluid, 1, &in_place, &mut r));
}

#[test]
fn environment_chance_reads_the_effects_place() {
    use horizon_world::{
        environment_attributes::AttributeMap,
        environment_system::Builder,
        loot::{LootEnvironment, LootLevel, LootPlace},
    };
    let condition = json!({"type":"minecraft:random_chance", "chance":{
        "type":"minecraft:environment_attribute", "attribute":"visual/star_brightness"
    }});
    let enchantments = sample();
    for (brightness, passes) in [(0.0, false), (1.0, true)] {
        let biome = AttributeMap::parse(&json!({"visual/star_brightness":brightness})).unwrap();
        let mut system = Builder::default();
        system.biome_layer([&biome]);
        let place = LootPlace {
            origin: Some([8.5, 70.0, -1.0]),
            level: Some(LootLevel {
                float_providers: std::collections::HashMap::from([(
                    "p:chance".to_owned(),
                    json!({
                        "type":"mul", "inputs":[1.0,condition["chance"]]
                    }),
                )])
                .into(),
                environment: Some(LootEnvironment {
                    system: system.build().into(),
                    biome: Some(biome),
                    weather: (0.0, 0.0),
                    held_time: None,
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let context = EffectContext {
            place: Some(&place),
            ..Default::default()
        };
        assert_eq!(
            enchantments.condition(&condition, 1, &context, &mut LegacyRandom::new(1)),
            passes
        );
        let named = json!({"type":"random_chance","chance":"p:chance"});
        assert_eq!(
            enchantments.condition(&named, 1, &context, &mut LegacyRandom::new(1)),
            passes
        );
    }
}

/// A `damage_protection` effect gated on `location_check` fires only
/// where the wearer's ORIGIN satisfies it: the entity-filtered value
/// path carries the origin through to the requirement.
#[test]
fn entity_filtered_effects_fire_at_their_origin() {
    let def = json!({
        "description":{"translate":"enchantment.minecraft.protection"},
        "effects":{"minecraft:damage_protection":[{
            "effect":{"type":"minecraft:add","value":3},
            "requirements":{"type":"minecraft:location_check",
                "predicate":{"position":{"y":{"min":60.0}}}}
        }]},
        "slots":["armor"],"supported_items":"#minecraft:enchantable/armor"
    });
    let e = Enchantments::default()
        .with_entries([("minecraft:protection", &def)])
        .unwrap()
        .unwrap();
    let mut boots = ItemStack::new("minecraft:iron_boots", 1);
    boots.enchant("minecraft:protection", 1);
    let mut r = LegacyRandom::new(1);
    let high = EffectContext {
        origin: Some([0.0, 64.0, 0.0]),
        ..Default::default()
    };
    let low = EffectContext {
        origin: Some([0.0, 0.0, 0.0]),
        ..Default::default()
    };
    assert_eq!(
        e.modify_value(
            Some(&boots),
            "minecraft:damage_protection",
            &high,
            &mut r,
            0.0
        ),
        3.0
    );
    assert_eq!(
        e.modify_value(
            Some(&boots),
            "minecraft:damage_protection",
            &low,
            &mut r,
            0.0
        ),
        0.0
    );
    assert_eq!(
        e.modify_value(
            Some(&boots),
            "minecraft:damage_protection",
            &EffectContext::default(),
            &mut r,
            0.0
        ),
        0.0
    );
}

#[test]
fn names_and_tooltip_order() {
    let e = sample();
    assert_eq!(e.full_name("minecraft:mending", 1).0, "mending");
    assert_eq!(e.full_name("minecraft:sharpness", 1).0, "sharpness I");
    // PvP & HUD's numbers: any level, past vanilla's numerals too; a one-level
    // enchantment still has none.
    let number = |id, level| e.full_name_with(None, id, level, true).0;
    assert_eq!(number("minecraft:sharpness", 5), "sharpness 5");
    assert_eq!(number("minecraft:sharpness", 255), "sharpness 255");
    assert_eq!(number("minecraft:mending", 1), "mending");
    let levels = vec![
        (Arc::from("minecraft:unbreaking"), 3),
        (Arc::from("minecraft:mending"), 1),
        (Arc::from("minecraft:sharpness"), 2),
    ];
    let lines: Vec<String> = e.tooltip(&levels).into_iter().map(|l| l.0).collect();
    assert_eq!(lines, ["sharpness II", "unbreaking III", "mending"]);
    assert!(!e.compatible("minecraft:sharpness", "minecraft:smite"));
    assert!(e.compatible("minecraft:sharpness", "minecraft:unbreaking"));
}

#[test]
fn high_enchantment_names_keep_the_untranslated_key() {
    let mut e = sample();
    assert_eq!(
        e.full_name_in(None, "minecraft:sharpness", 255).0,
        "sharpness enchantment.level.255"
    );
    // A pack may supply names beyond vanilla's I through X, including
    // the English fallback used when no client language is loaded.
    e.lang.insert("enchantment.level.11".into(), "XI".into());
    assert_eq!(
        e.full_name_in(None, "minecraft:sharpness", 11).0,
        "sharpness XI"
    );
}

/// A server's data-pack enchantment the game lacks is named by the
/// `description` it sent (`Enchantment.getFullname`), with the level
/// numeral unless both the level and the maximum are 1.
#[test]
fn synced_entries_name_themselves() {
    let e = sample();
    assert_eq!(e.full_name("enchex:drill", 2).0, "enchex:drill II");
    let drill = json!({"description":{"text":"Drill"},"max_level":3,"supported_items":"#minecraft:enchantable/mining"});
    let hex = json!({"description":"Hex","max_level":1});
    let synced = e
        .with_entries([("enchex:drill", &drill), ("enchex:hex", &hex)])
        .unwrap()
        .unwrap();
    assert_eq!(synced.full_name("enchex:drill", 2).0, "Drill II");
    assert_eq!(synced.full_name("enchex:drill", 1).0, "Drill I");
    assert_eq!(synced.full_name("enchex:hex", 1).0, "Hex");
    assert_eq!(synced.full_name("minecraft:sharpness", 1).0, "sharpness I");
    assert_eq!(synced.list.len(), e.list.len() + 2);
    assert!(e.with_entries([]).unwrap().is_none());
}

#[test]
fn synced_definitions_replace_local_enchantments_only_for_that_server() {
    let local = sample();
    let id = "minecraft:sharpness";
    let other = json!({"description":"Keen", "max_level":10, "anvil_cost":2});
    let synced = local.with_entries([(id, &other)]).unwrap().unwrap();
    assert_eq!(synced.get(id).unwrap().max_level, 10);
    assert_eq!(synced.get(id).unwrap().anvil_cost, 2);
    assert_eq!(synced.full_name(id, 1).0, "Keen I");
    assert_eq!(synced.list.len(), local.list.len());
    assert_eq!(local.get(id).unwrap().max_level, 5);
    assert_eq!(local.full_name(id, 1).0, "sharpness I");
}

#[test]
fn synced_overrides_bind_exclusive_sets_to_server_tags() {
    let local = sample();
    let server_tag = "horizon:enchantment/minecraft/sharpness/exclusive_set";
    let sharpness = json!({
        "description": "Sharpness",
        "max_level": 10,
        "exclusive_set": format!("#{server_tag}"),
    });
    let smite = json!({"description": "Smite", "max_level": 5});
    let server_tags = HashMap::from([(server_tag.to_owned(), vec![Arc::from("minecraft:smite")])]);
    let synced = local
        .with_entries_and_tags(
            [
                ("minecraft:sharpness", &sharpness),
                ("minecraft:smite", &smite),
            ],
            Some(server_tags),
        )
        .unwrap()
        .unwrap();
    assert!(!synced.compatible("minecraft:sharpness", "minecraft:smite"));
    assert!(synced.compatible("minecraft:sharpness", "minecraft:unbreaking"));
    assert!(!synced.in_tag("minecraft:curse", "minecraft:sharpness"));

    // Without the server tag entry, the same override leaves the pair compatible.
    let cleared = local
        .with_entries_and_tags(
            [
                ("minecraft:sharpness", &sharpness),
                ("minecraft:smite", &smite),
            ],
            Some(HashMap::new()),
        )
        .unwrap()
        .unwrap();
    assert!(cleared.compatible("minecraft:sharpness", "minecraft:smite"));
}

#[test]
fn invalid_override_for_known_id_keeps_local_definition() {
    let mut local = sample();
    local
        .custom_damage
        .insert(Arc::from("minecraft:sharpness"), vec![]);
    let invalid = json!({"exclusive_set": {"type": "neoforge:any"}});
    let valid = json!({"description": "Smite II", "max_level": 7});
    assert!(
        local
            .with_entries([("minecraft:sharpness", &invalid)])
            .unwrap()
            .is_none()
    );

    let synced = local
        .with_entries([
            ("minecraft:sharpness", &invalid),
            ("minecraft:smite", &valid),
        ])
        .unwrap()
        .unwrap();
    assert_eq!(synced.get("minecraft:sharpness").unwrap().max_level, 5);
    assert!(synced.custom_damage.contains_key("minecraft:sharpness"));
    assert_eq!(synced.get("minecraft:smite").unwrap().max_level, 7);

    let unknown = local.with_entries([("example:invalid", &invalid)]);
    assert!(unknown.is_err());
}

/// The enchantment's name and its level come from the selected language,
/// with the English name loaded above as the fallback.
#[test]
fn names_follow_the_language() {
    struct Mem(HashMap<String, Vec<u8>>);
    impl horizon_client_core::lang::ResourceSource for Mem {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.0.get(path).cloned()
        }
    }
    let ru = Mem(HashMap::from([(
        "assets/minecraft/lang/ru_ru.json".to_owned(),
        r#"{"enchantment.minecraft.sharpness":"Острота","enchantment.level.5":"V"}"#
            .as_bytes()
            .to_vec(),
    )]));
    let ru = horizon_client_core::lang::Language::load(&[&ru], "ru_ru");
    let e = sample();
    assert_eq!(
        e.full_name_in(Some(&ru), "minecraft:sharpness", 5).0,
        "Острота V"
    );
    // mending carries no key in the fixture: the English name stays.
    assert_eq!(
        e.full_name_in(Some(&ru), "minecraft:mending", 1).0,
        "mending"
    );
}

#[cfg(test)]
mod effects_and_loading_tests;
