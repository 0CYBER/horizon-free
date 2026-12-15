use super::*;
use crate::game::is_game_master_block;

impl Game<'_> {
    /// `MultiPlayerGameMode.destroyBlock`: the predicted break.
    pub(in crate::game) fn predict_break(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        sequence: i32,
    ) {
        // `oldBlock instanceof GameMasterBlock && !player.canUseGameMasterBlocks()`: a command,
        // structure, jigsaw or test block stays, with no sound or particles, before
        // playerWillDestroy and setBlock. The caller's action still goes to the server, which
        // refuses it the same way.
        if is_game_master_block(&self.res.facts().get(state).name)
            && !self.can_use_game_master_blocks()
        {
            self.mining = None;
            return;
        }
        self.player_broke_block(state);
        // Block.playerWillDestroy's destroy event (particles and the break
        // sound), which BaseFireBlock skips: the server's extinguish sound
        // is all a player hears.
        if !self.res.facts().get(state).has_class("BaseFireBlock") {
            self.play_break_sound(pos, state);
            self.destroy_particles(pos, state);
        }
        // `level.setBlock(pos, fluidState.createLegacyBlock(), 11)`: a waterlogged block,
        // kelp or seagrass leaves its water, the state the server's update will carry,
        // and updates neighbour shapes locally while reconciling every resulting write
        // under the same sequence.
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let changes = self.with_level(|b, level, _| {
            let mut preview = DryLevel::new(level);
            if b.remove_block(
                &mut preview,
                &mut horizon_world::level::Ticks::default(),
                at,
                false,
            ) {
                preview.into_changes()
            } else {
                Vec::new()
            }
        });
        if !changes.is_empty() {
            let removed = self.with_player_block_edit(|g| {
                g.predict_blocks(&changes, sequence);
                g.world.block(pos[0], pos[1], pos[2]) != state
            });
            if removed {
                self.native_client_player_destroyed_block(pos, state, None);
            }
        }
        self.mining = None;
    }
}
