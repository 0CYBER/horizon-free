//! What follows a block a client writes from the server or a prediction (vanilla's
//! `Level.setBlock` on a `ClientLevel`), out of remote.rs, which may not grow: the moving piston
//! it replaces stops, then client listeners and block parts hear the change.
use super::Game;
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;

impl Game<'_> {
    /// The block at `pos` went from `previous` to `state` in the client's world.
    pub(super) fn client_block_written(
        &mut self,
        pos: [i32; 3],
        previous: BlockStateId,
        state: BlockStateId,
        predicted: bool,
    ) {
        if previous == state {
            return;
        }
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        // LevelChunk.setBlockState removes the block entity of a block
        // that changes: the moving piston the client's moveBlocks made
        // stops when the server places what it moved (arismoko/horizon#3002).
        let facts = self.res.facts();
        let moving = |s: BlockStateId| &*facts.get(s).name == "minecraft:moving_piston";
        if moving(previous) && !moving(state) {
            self.forget_moving_piston(at);
            self.moving_pistons_stale = true;
        }
        self.client_block_changed(at, previous, state, predicted);
        // Only a scoped listener needs a level adapter.
        if !mod_api::__private::has_scoped_hook(mod_api::HookId::OnBlockStateChange) {
            return;
        }
        let listens = |s| {
            crate::game::api_values::block_state::block_listens(
                mod_api::HookId::OnBlockStateChange,
                s,
            )
        };
        if listens(previous) || listens(state) {
            self.with_level(|_, level, _| level.block_state_change(at, previous, state, predicted));
        }
    }
}
