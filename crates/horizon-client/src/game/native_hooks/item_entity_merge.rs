use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The `item_entity_merge` hook point.
    pub(in crate::game) fn native_item_entity_merge(
        &mut self,
        dimension: &str,
        into: u32,
        into_stack: &ItemStack,
        from: u32,
        from_stack: &ItemStack,
        canceled: &mut bool,
    ) {
        self.fire_item_entity_merge(dimension, into, into_stack, from, from_stack, canceled);
    }
}
