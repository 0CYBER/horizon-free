use super::*;

impl Game<'_> {
    /// The selected vanilla block entity renderer is about to submit its geometry.
    pub(in crate::game) fn native_render_block_entity_pre(
        &self,
        block: &str,
        pos: [i32; 3],
        state: BlockStateId,
        entity: Option<BlockEntityRef>,
        draw: &mut BlockEntityDraw,
        canceled: &mut bool,
    ) {
        self.fire_render_block_entity_pre(block, pos, state, entity, draw, canceled);
    }

    /// The selected renderer finished. The pre hook's pose does not carry over.
    pub(in crate::game) fn native_render_block_entity_post(
        &self,
        block: &str,
        pos: [i32; 3],
        state: BlockStateId,
        entity: Option<BlockEntityRef>,
        draw: &mut BlockEntityDraw,
    ) {
        self.fire_render_block_entity_post(block, pos, state, entity, draw);
    }
}
