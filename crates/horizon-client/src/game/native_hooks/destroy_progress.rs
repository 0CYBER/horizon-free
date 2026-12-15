use super::*;

impl Game<'_> {
    /// The share of the block `state` at `pos` one tick of `player`'s dig breaks, when a block
    /// part answers (`BlockBehaviour.getDestroyProgress`, overridden per block). `vanilla` is
    /// what the rule gives without the part, the override's `super.getDestroyProgress(...)`.
    pub(in crate::game) fn native_destroy_progress(
        &mut self,
        player: u32,
        pos: [i32; 3],
        state: BlockStateId,
        vanilla: f32,
        progress: &mut Option<f32>,
    ) {
        self.fire_destroy_progress(player, pos, state, vanilla, progress);
    }
}
