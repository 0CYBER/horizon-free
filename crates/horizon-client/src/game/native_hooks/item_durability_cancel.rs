use super::*;
use crate::game::durability::Wearer;

impl Game<'_> {
    /// `stack` is about to take `amount` points of wear, worn or used by `player` (the acting
    /// player, `None` for a mob, a stand or a dispenser). Change `amount` (0 or less leaves the
    /// item whole) or set `canceled` for no wear. Server-side.
    pub(in crate::game) fn native_item_durability_cancel(
        &mut self,
        player: Option<u128>,
        stack: &ItemStack,
        amount: &mut i32,
        canceled: &mut bool,
    ) {
        self.fire_item_durability_cancel(player, stack, amount, canceled);
    }

    /// The wear left of `loss` points on `stack` after the mods' `item_durability_cancel`:
    /// `loss` itself while no mod listens.
    pub(in crate::game) fn item_durability_cancel_loss(
        &mut self,
        stack: &ItemStack,
        loss: u32,
        wearer: Wearer,
    ) -> u32 {
        if !mod_api::__private::listened(mod_api::HookId::ItemDurabilityCancel) {
            return loss;
        }
        let player = (wearer == Wearer::Player).then(|| self.native_acting_id());
        let mut points = loss.min(i32::MAX as u32) as i32;
        let mut canceled = false;
        self.native_item_durability_cancel(player, stack, &mut points, &mut canceled);
        if canceled { 0 } else { points.max(0) as u32 }
    }
}
