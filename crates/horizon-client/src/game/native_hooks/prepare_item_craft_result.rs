use super::*;

impl Game<'_> {
    /// The server prepared a crafting result for `player`. `pos` is the table or
    /// None for the inventory. `inputs` is the grid in row order, empty cells included.
    /// `result` starts with the recipe output or the answer to `prepare_item_craft`.
    /// Each listener may replace it or clear it with None before the player can take it.
    pub(in crate::game) fn native_prepare_item_craft_result(
        &mut self,
        player: u128,
        name: &str,
        pos: Option<[i32; 3]>,
        inputs: &[Option<ItemStack>],
        result: &mut Option<ItemStack>,
    ) {
        self.fire_prepare_item_craft_result(player, name, pos, inputs, result);
    }
}
