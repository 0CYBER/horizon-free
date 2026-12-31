use super::*;

/// `Player.getSlot`'s slots this view supplies: the inventory in its
/// vanilla ids, the hands and armour, the cursor and the 2x2 grid.
#[test]
fn player_slots_project_inventory_equipment_and_menu_slots() {
    let mut inventory = vec![None; 36];
    inventory[0] = Some(ItemStack::new("minecraft:bread", 2));
    inventory[9] = Some(ItemStack::new("minecraft:diamond", 1));
    let mut armor = [None, None, None, None];
    armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
    armor[3] = Some(ItemStack::new("minecraft:iron_boots", 1));
    let offhand = Some(ItemStack::new("minecraft:torch", 3));
    let carried = Some(ItemStack::new("minecraft:stick", 1));
    let mut craft = vec![None; 9];
    craft[0] = Some(ItemStack::new("minecraft:oak_planks", 4));

    let slots = player_slot_map(
        &inventory,
        0,
        &armor,
        &offhand,
        &carried,
        &craft,
        2,
        &std::collections::HashMap::new(),
    );

    assert_eq!(slots[&0].id, "minecraft:bread");
    assert_eq!(slots[&9].id, "minecraft:diamond");
    assert_eq!(slots[&98].id, "minecraft:bread");
    assert_eq!(slots[&99].id, "minecraft:torch");
    assert_eq!(slots[&100].id, "minecraft:iron_boots");
    assert_eq!(slots[&101].id, "minecraft:air");
    assert_eq!(slots[&103].id, "minecraft:iron_helmet");
    assert_eq!(slots[&105].id, "minecraft:air");
    assert_eq!(slots[&106].id, "minecraft:air");
    assert_eq!(slots[&499].id, "minecraft:stick");
    assert_eq!(slots[&500].id, "minecraft:oak_planks");
    assert!(
        !slots.contains_key(&200),
        "the ender chest is not projected"
    );
}
