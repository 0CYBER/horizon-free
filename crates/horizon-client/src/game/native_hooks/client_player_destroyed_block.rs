use super::*;

/// The hook point. Does nothing in Horizon.
impl Game<'_> {
    /// The local player's predicted break removed the block `state` from
    /// `pos` on this client: `MultiPlayerGameMode.destroyBlock`'s
    /// `Block.destroy` call, once the predicted removal changed the block.
    /// `state` is read just before the removal and `block_entity` is none.
    /// Client-side.
    pub(in crate::game) fn native_client_player_destroyed_block(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        block_entity: Option<Compound>,
    ) {
        self.fire_client_player_destroyed_block(pos, state, block_entity);
    }
}
