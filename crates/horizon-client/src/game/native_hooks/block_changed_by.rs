use super::*;

impl GameLevel<'_> {
    /// A block changed on an authoritative server, with who or what changed it, and the saved
    /// data of the block entity the change removed or replaced. Fired only while a mod listens.
    #[inline(always)]
    pub(in crate::game) fn native_block_changed_by(
        &self,
        dimension: LevelDimension,
        pos: BlockPos,
        old: BlockStateId,
        new: BlockStateId,
        cause: &mod_api::BlockChangeCause,
        old_block_entity: Option<Compound>,
    ) {
        self.fire_block_changed_by(dimension, pos, old, new, cause, old_block_entity);
    }
}
