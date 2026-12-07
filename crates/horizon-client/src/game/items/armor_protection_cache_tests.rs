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
