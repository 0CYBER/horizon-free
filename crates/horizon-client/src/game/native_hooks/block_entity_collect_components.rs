use super::*;

impl Game<'_> {
    /// What the mod block entity `entity` at `pos` puts on the item it becomes
    /// (`BlockEntity.collectImplicitComponents`): set `components` to a compound of
    /// component id to value. Asked when a loot table copies components from the block
    /// entity and when a creative player picks the block with Ctrl.
    pub(in crate::game) fn native_block_entity_collect_components(
        pos: [i32; 3],
        level: LevelRef,
        entity: &ModBlockEntity,
        components: &mut Option<horizon_core::nbt::Compound>,
    ) {
        Self::fire_block_entity_collect_components(pos, level, entity, components);
    }
}
