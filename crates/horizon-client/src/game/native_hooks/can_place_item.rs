use super::*;
use horizon_world::registry::BlockStateId;

impl Game<'_> {
    /// Whether `stack` may be placed into `slot` of the mod container block entity `entity`
    /// at `pos` with current block state `state` (`Container.canPlaceItem`). `Some(true)`
    /// allows, `Some(false)` refuses, and `None` keeps the container's default `inputs` rule.
    pub(in crate::game) fn native_can_place_item(
        pos: BlockPos,
        state: BlockStateId,
        entity: &ModBlockEntity,
        slot: u32,
        stack: &ItemStack,
        allowed: &mut Option<bool>,
    ) {
        Self::fire_can_place_item(pos, state, entity, slot, stack, allowed);
    }
}
