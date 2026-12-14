use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// Vanilla's `Item.getName(ItemStack)`: the display name of `stack`.
    /// `name` arrives as `None`; setting `Some(text)` replaces the default
    /// (`minecraft:item_name` or the item's own name). `minecraft:custom_name`
    /// still wins over both. Both sides.
    pub(in crate::game) fn native_item_name(&self, stack: &ItemStack, name: &mut Option<Text>) {
        self.fire_item_name(stack, name);
    }
}
