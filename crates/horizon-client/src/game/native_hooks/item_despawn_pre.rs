use super::*;

impl Game<'_> {
    /// Last chance to keep an expiring drop after item_expire extensions.
    pub(in crate::game) fn native_item_despawn_pre(
        &mut self,
        item: ItemEntityRef,
        level: LevelRef,
        pos: [f64; 3],
        stack: &ItemStack,
        canceled: &mut bool,
    ) {
        self.fire_item_despawn_pre(item, level, pos, stack, canceled);
    }
}
