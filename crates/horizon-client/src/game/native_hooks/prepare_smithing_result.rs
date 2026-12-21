use super::*;

impl Game<'_> {
    /// The server prepared a smithing result for `player` at `pos`. `inputs` holds
    /// the template, base and addition in that order. `result` starts with the
    /// recipe output or the answer to `prepare_smithing`. Each listener sees the
    /// previous answer and may replace it or clear it with None.
    pub(in crate::game) fn native_prepare_smithing_result(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        inputs: &[Option<ItemStack>],
        result: &mut Option<ItemStack>,
    ) {
        self.fire_prepare_smithing_result(player, name, pos, inputs, result);
    }
}
