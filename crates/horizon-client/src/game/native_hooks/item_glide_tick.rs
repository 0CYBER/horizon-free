use super::*;

impl Game<'_> {
    /// `IItemExtension.elytraFlightTick`: `stack`, worn by `entity`, is the
    /// glider whose turn it is to take the glide's wear, `ticks` glide ticks
    /// into the glide. Set `canceled` to skip vanilla's point. Server-side.
    pub(in crate::game) fn native_item_glide_tick(
        &mut self,
        stack: &ItemStack,
        entity: Option<LivingRef>,
        ticks: i32,
        canceled: &mut bool,
    ) {
        self.fire_item_glide_tick(stack, entity, ticks, canceled);
    }

    /// The parts' `item_glide_tick`: whether vanilla's point of wear for this
    /// glider is skipped (`false` while no mod listens).
    pub(in crate::game) fn glide_tick_canceled(
        &mut self,
        stack: &ItemStack,
        entity: Option<LivingRef>,
        ticks: i32,
    ) -> bool {
        if !mod_api::__private::has_part_hook(mod_api::HookId::ItemGlideTick) {
            return false;
        }
        let mut canceled = false;
        self.native_item_glide_tick(stack, entity, ticks, &mut canceled);
        canceled
    }
}
