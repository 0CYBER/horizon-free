use super::*;

/// The armor's protection is worked out again for other enchantments or items, not for wear.
#[test]
fn worn_armor_keeps_its_protection_and_other_armor_does_not() {
    let enchanted = |damage: u32, level: u32| {
        let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
        let tag = horizon_client::item_data::command_components(&format!(
            "[minecraft:enchantments={{\"minecraft:protection\":{level}}}]"
        ))
        .unwrap();
        let (_, extra) = horizon_client::item_data::decode_components(Some(&tag));
        stack.extra = extra;
        stack.damage = damage;
        Some(stack)
    };
    let cached = vec![None, enchanted(3, 4), None, None];
    assert!(potions::same_protection_armor(
        &cached,
        &[None, enchanted(9, 4), None, None]
    ));
    assert!(!potions::same_protection_armor(
        &cached,
        &[None, enchanted(3, 3), None, None]
    ));
    assert!(!potions::same_protection_armor(
        &cached,
        &[None, None, None, None]
    ));
    let plain = Some(ItemStack::new("minecraft:iron_chestplate", 1));
    assert!(!potions::same_protection_armor(
        &cached,
        &[None, plain, None, None]
    ));
}

/// A `damage_protection` effect whose requirements read the location
/// (even nested) bypasses the protection cache; an ungated one does not.
#[test]
fn location_gated_protection_bypasses_the_cache() {
    let gated = serde_json::json!({
        "description": {"translate": "enchantment.minecraft.protection"},
        "effects": {"minecraft:damage_protection": [{
            "effect": {"type": "minecraft:add", "value": 2},
            "requirements": {"type": "minecraft:all_of", "terms": [
                {"type": "minecraft:location_check",
                 "predicate": {"position": {"y": {"min": 60.0}}}},
                {"type": "minecraft:random_chance", "chance": 1.0}
            ]}
        }]},
        "max_cost": {"base": 1, "per_level_above_first": 9},
        "min_cost": {"base": 1, "per_level_above_first": 9},
        "slots": ["armor"],
        "supported_items": "#minecraft:enchantable/armor",
        "weight": 10
    });
    let plain = serde_json::json!({
        "description": {"translate": "enchantment.minecraft.protection"},
        "effects": {"minecraft:damage_protection": [{
            "effect": {"type": "minecraft:add", "value": 1}
        }]},
        "max_cost": {"base": 1, "per_level_above_first": 9},
        "min_cost": {"base": 1, "per_level_above_first": 9},
        "slots": ["armor"],
        "supported_items": "#minecraft:enchantable/armor",
        "weight": 10
    });
    let mut environment = plain.clone();
    environment["effects"]["minecraft:damage_protection"][0]["requirements"] = serde_json::json!({
        "type": "minecraft:random_chance",
        "chance": {"type": "minecraft:environment_attribute", "attribute": "minecraft:audio/music_volume"}
    });
    let mut named = plain.clone();
    named["effects"]["minecraft:damage_protection"][0]["requirements"] = serde_json::json!({
        "condition": "minecraft:random_chance",
        "chance": "test:biome_chance"
    });
    let enchantments = crate::enchant::Enchantments::default()
        .with_entries([
            ("test:gated", &gated),
            ("test:environment", &environment),
            ("test:named", &named),
            ("test:plain", &plain),
        ])
        .unwrap()
        .unwrap();
    let boots = |id: &str| {
        let mut stack = ItemStack::new("minecraft:iron_boots", 1);
        stack.data_mut().enchantments = vec![(Arc::from(id), 1)];
        Some(stack)
    };
    for id in ["test:gated", "test:environment", "test:named"] {
        assert!(
            potions::protection_reads_location(&[boots(id)], &enchantments),
            "{id}"
        );
    }
    assert!(!potions::protection_reads_location(
        &[boots("test:plain")],
        &enchantments
    ));
    assert!(!potions::protection_reads_location(&[None], &enchantments));
}
