use super::*;

impl Game<'_> {
    /// `Block.setPlacedBy`: once the block's final state, block entity and vanilla
    /// `setPlacedBy` work exist, before `ItemPart::on_block_placed_by` on block-item
    /// placements.
    pub(in crate::game) fn native_set_placed_by(&mut self, call: super::fire::SetPlacedByCall<'_>) {
        self.fire_set_placed_by(call);
    }

    /// Dispatch `BlockPart::set_placed_by` for the block currently at `pos` in the
    /// active level, skipping event construction and stack conversion when no part
    /// subscribes.
    pub(in crate::game) fn block_set_placed_by_at(
        &mut self,
        pos: BlockPos,
        placer: Option<mod_api::EntityRef>,
        stack: Option<&ItemStack>,
    ) {
        if !self.is_logical_server() {
            return;
        }
        let state = self.world.block(pos.x, pos.y, pos.z);
        if !crate::game::api_values::block_state::block_listens(mod_api::HookId::SetPlacedBy, state)
        {
            return;
        }
        let Some(level) = self.level(self.dim.id()) else {
            return;
        };
        self.native_set_placed_by(super::fire::SetPlacedByCall {
            level,
            pos: [pos.x, pos.y, pos.z],
            state,
            placer,
            stack,
        });
    }

    /// Dispatch `BlockPart::set_placed_by` for `level` and `pos`, skipping event
    /// construction and stack conversion when no part subscribes.
    pub(in crate::game) fn block_set_placed_by(
        &mut self,
        level: mod_api::LevelRef,
        pos: BlockPos,
        placer: Option<mod_api::EntityRef>,
        stack: Option<&ItemStack>,
    ) {
        if !self.is_logical_server() {
            return;
        }
        let state = self.world.block(pos.x, pos.y, pos.z);
        if !crate::game::api_values::block_state::block_listens(mod_api::HookId::SetPlacedBy, state)
        {
            return;
        }
        self.native_set_placed_by(super::fire::SetPlacedByCall {
            level,
            pos: [pos.x, pos.y, pos.z],
            state,
            placer,
            stack,
        });
    }
}
