//! Inventory slot definitions visible to the game.
pub fn inventory_slots() -> Vec<(String, crate::InventorySlotDefinition)> {
    crate::parts::installed_inventory_slots()
}
