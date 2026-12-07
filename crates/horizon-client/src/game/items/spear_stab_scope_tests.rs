use super::*;

/// Only a spear's use builds the list of the players it could stab.
#[test]
fn only_a_spear_in_use_needs_the_players_to_stab() {
    let mut inventory = vec![None; 36];
    inventory[0] = Some(ItemStack::new("minecraft:iron_spear", 1));
    inventory[1] = Some(ItemStack::new("minecraft:shield", 1));
    let spear = ItemStack::new("minecraft:wooden_spear", 1);
    assert!(spear_players::uses_spear(&inventory, None, 0));
    assert!(!spear_players::uses_spear(&inventory, None, 1));
    assert!(!spear_players::uses_spear(&inventory, None, 2));
    assert!(!spear_players::uses_spear(&inventory, None, 99));
    assert!(spear_players::uses_spear(
        &inventory,
        Some(&spear),
        shield::OFFHAND_SLOT
    ));
    assert!(!spear_players::uses_spear(
        &inventory,
        Some(&inventory[1].clone().unwrap()),
        shield::OFFHAND_SLOT
    ));
    assert!(!spear_players::uses_spear(
        &inventory,
        None,
        shield::OFFHAND_SLOT
    ));
}
