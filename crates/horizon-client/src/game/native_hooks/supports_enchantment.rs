use super::*;

impl Game<'_> {
    /// `IItemExtension.supportsEnchantment`: can `stack`'s item carry `enchantment`?
    /// `supported` arrives as `None`; the first part returning `Some(bool)` wins,
    /// otherwise `supported_items` holds. Asked once per enchantment when parts install,
    /// with the item's default stack (`resolve_support_answers`). Both sides.
    #[inline(never)]
    pub(in crate::game) fn native_supports_enchantment(
        &self,
        stack: &ItemStack,
        enchantment: &str,
        supported: &mut Option<bool>,
    ) {
        self.fire_supports_enchantment(stack, enchantment, supported);
    }
}
