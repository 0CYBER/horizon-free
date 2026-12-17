use super::super::*;
use crate::enchantment_answers::EnchantmentAnswers;

fn data() -> LootData {
    let root = std::env::temp_dir().join(format!("loot-enchant-answers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let files = [
        (
            "items.json",
            r#"{
                "minecraft:diamond_sword": {"minecraft:enchantable": {"value": 10}},
                "minecraft:stick": {"minecraft:enchantable": {"value": 10}},
                "minecraft:book": {"minecraft:enchantable": {"value": 1}}
            }"#,
        ),
        (
            "data/minecraft/tags/item/enchantable/sword.json",
            r#"{"values":["minecraft:diamond_sword"]}"#,
        ),
        (
            "data/minecraft/enchantment/sharpness.json",
            r##"{
                "supported_items": ["#enchantable/sword"],
                "primary_items": "diamond_sword",
                "weight": 10,
                "max_level": 1,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 100, "per_level_above_first": 0},
                "anvil_cost": 1,
                "slots": ["mainhand"]
            }"##,
        ),
        (
            "data/minecraft/loot_table/random_sword.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond_sword","modifier":[{"type":"minecraft:enchant_randomly","options":"minecraft:sharpness","only_compatible":true}]}]}]}"#,
        ),
        (
            "data/minecraft/loot_table/random_stick.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick","modifier":[{"type":"minecraft:enchant_randomly","options":"minecraft:sharpness","only_compatible":true}]}]}]}"#,
        ),
        (
            "data/minecraft/loot_table/levels_sword.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond_sword","modifier":[{"type":"minecraft:enchant_with_levels","levels":10,"options":"minecraft:sharpness"}]}]}]}"#,
        ),
        (
            "data/minecraft/loot_table/levels_stick.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick","modifier":[{"type":"minecraft:enchant_with_levels","levels":10,"options":"minecraft:sharpness"}]}]}]}"#,
        ),
        (
            "data/minecraft/loot_table/levels_book.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:book","modifier":[{"type":"minecraft:enchant_with_levels","levels":10,"options":"minecraft:sharpness"}]}]}]}"#,
        ),
    ];
    for (rel, body) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
    }
    let defaults = crate::item_defaults::read(&root).unwrap();
    let loaded = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    loaded
}

fn roll_enchanted(data: &LootData, table: &str) -> bool {
    let mut rng = LegacyRandom::new(7);
    let stacks = data.roll_entity(table, &mut rng, &EntityLootParams::default());
    assert_eq!(stacks.len(), 1);
    !stacks[0].enchantments.is_empty()
}

#[test]
fn loot_enchant_reads_short_ids_support_and_primary_answers() {
    let data = data();
    let sharp: Arc<str> = "minecraft:sharpness".into();
    // Both the short array tag and the short primary item ID resolve at load.
    assert!(roll_enchanted(&data, "minecraft:random_sword"));
    assert!(!roll_enchanted(&data, "minecraft:random_stick"));
    assert!(roll_enchanted(&data, "minecraft:levels_sword"));
    assert!(!roll_enchanted(&data, "minecraft:levels_stick"));
    assert!(roll_enchanted(&data, "minecraft:levels_book"));

    // Support answers override enchant_randomly and govern enchant_with_levels support check.
    let mut support = EnchantmentAnswers::new();
    support.insert(
        "minecraft:diamond_sword".into(),
        HashMap::from([(sharp.clone(), false)]),
    );
    support.insert(
        "minecraft:stick".into(),
        HashMap::from([(sharp.clone(), true)]),
    );
    data.support_answers().install(support);
    assert!(!roll_enchanted(&data, "minecraft:random_sword"));
    assert!(roll_enchanted(&data, "minecraft:random_stick"));
    assert!(!roll_enchanted(&data, "minecraft:levels_sword"));
    // Stick is supported, but not in primary_items.
    assert!(!roll_enchanted(&data, "minecraft:levels_stick"));

    // Primary answers override enchant_with_levels, including refusing a plain book.
    let mut primary = EnchantmentAnswers::new();
    primary.insert(
        "minecraft:stick".into(),
        HashMap::from([(sharp.clone(), true)]),
    );
    primary.insert(
        "minecraft:book".into(),
        HashMap::from([(sharp.clone(), false)]),
    );
    data.primary_answers().install(primary);
    assert!(roll_enchanted(&data, "minecraft:levels_stick"));
    assert!(!roll_enchanted(&data, "minecraft:levels_book"));
}

#[test]
fn qualify_holder_set_recurses_into_compound_neoforge_sets() {
    let mut v = serde_json::json!({
        "type": "neoforge:not",
        "value": {
            "type": "neoforge:or",
            "values": ["diamond_sword", "#enchantable/sword"]
        }
    });
    crate::enchantment_answers::qualify_holder_set(&mut v);
    assert_eq!(
        v,
        serde_json::json!({
            "type": "neoforge:not",
            "value": {
                "type": "neoforge:or",
                "values": ["minecraft:diamond_sword", "#minecraft:enchantable/sword"]
            }
        })
    );
}
