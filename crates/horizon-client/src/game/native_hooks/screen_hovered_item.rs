use super::*;
use horizon_client::creative::Creative;

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    pub(in crate::game) fn screen_hovered_stack_in_batch(
        &self,
        batch: &HudBatch,
    ) -> Option<ItemStack> {
        if !matches!(self.screen, Screen::Inventory | Screen::Creative) {
            return None;
        }
        let (x, y) = self.cursor.pixel();
        let slot = self.slot_at(batch, x, y)?;
        if slot >= Creative::DISPLAY {
            self.creative_screen
                .display_window(&self.pack.names)
                .stack(slot)
                .cloned()
        } else {
            self.slot_view(slot)
        }
    }

    /// The full item stack in the slot under the pointer on the open container or creative screen
    /// (`AbstractContainerScreen.getHoveredSlot().getItem()`), components included.
    /// Returns None over no slot, an empty slot, the creative trash slot, or when no container
    /// or creative screen is open.
    pub(in crate::game) fn screen_hovered_stack(&self) -> Option<ItemStack> {
        if !matches!(self.screen, Screen::Inventory | Screen::Creative) || !self.screen_hooks_open()
        {
            return None;
        }
        let size = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])?;
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        self.screen_hovered_stack_in_batch(&batch)
    }

    /// The id of the item in the slot under the pointer on the open container or creative screen
    /// (`AbstractContainerScreen.getHoveredSlot().getItem()`), None over no slot or an empty one.
    pub(in crate::game) fn screen_hovered_item(&self) -> Option<mod_api::ItemKey> {
        mod_api::__private::item_key(&self.screen_hovered_stack()?.item)
    }
}
