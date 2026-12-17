use super::*;

impl Game<'_> {
    /// `CampfireBlock.isLitCampfire(state)` inside `isSmokeyPos`: whether a mod's block `state` at
    /// `pos` smokes the hive above it like a lit campfire. `smokey` starts `None`; a part sets
    /// `Some(true)`. Server-side.
    pub(in crate::game) fn native_smokey_source(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        smokey: &mut Option<bool>,
    ) {
        self.fire_smokey_source(pos, state, smokey);
    }

    /// Whether a mod's block at `(x, y, z)` counts as a lit campfire for `isSmokeyPos`. False with
    /// no listener, without looking anything up.
    pub(in crate::game) fn mod_smokey_source(&self, x: i32, y: i32, z: i32) -> bool {
        let state = self.world.block(x, y, z);
        // The hook is block-scoped: a mod listens through the `BlockPart`s attached to its
        // blocks, not through a global `Hooks` subscription.
        if !crate::game::api_values::block_state::block_listens(
            mod_api::HookId::SmokeySource,
            state,
        ) {
            return false;
        }
        let mut smokey = None;
        self.native_smokey_source(BlockPos::new(x, y, z), state, &mut smokey);
        smokey == Some(true)
    }
}
