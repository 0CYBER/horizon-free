//! `ItemStack::matches_ignoring_damage`: the comparison that tells whether a worn stack's
//! attribute modifiers can have changed (durability alone cannot change them).
use crate::items::ItemStack;

fn chestplate() -> ItemStack {
    ItemStack::new("minecraft:diamond_chestplate", 1)
}

/// Wear alone changes nothing the attribute modifiers read.
#[test]
fn durability_alone_matches() {
    let mut worn = chestplate();
    worn.damage = 37;
    assert!(chestplate().matches_ignoring_damage(&worn));
    assert!(worn.matches_ignoring_damage(&chestplate()));
    assert!(
        !chestplate().matches(&worn),
        "vanilla's `matches` sees the wear"
    );
}

/// Everything else that the modifiers can depend on still tells stacks apart.
#[test]
fn item_count_and_components_still_differ() {
    let base = chestplate();
    assert!(!base.matches_ignoring_damage(&ItemStack::new("minecraft:iron_chestplate", 1)));
    assert!(!base.matches_ignoring_damage(&ItemStack::new("minecraft:diamond_chestplate", 2)));
    let mut enchanted = chestplate();
    enchanted.data_mut().enchantments = vec![("minecraft:protection".into(), 4)];
    assert!(!base.matches_ignoring_damage(&enchanted));
    let mut level_up = enchanted.clone();
    level_up.data_mut().enchantments = vec![("minecraft:protection".into(), 5)];
    assert!(!enchanted.matches_ignoring_damage(&level_up));
    // Same enchantments, different wear: still the same for the modifiers.
    let mut worn = enchanted.clone();
    worn.damage = 100;
    assert!(enchanted.matches_ignoring_damage(&worn));
}
