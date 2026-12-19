//! State-only piston reaction override.
pub trait Hooks {
    /// Resolve a state's piston reaction at load and reload on both sides. None keeps the
    /// properties' reaction. Answers must depend only on state. Unbreakable blocks still
    /// refuse movement. The reaction is checked first; push-pull and ignore-entity
    /// then reach the shared block-entity rule. An otherwise-pushable block with a block entity
    /// moves only when `piston_carries_block_entity` answers true, using the carry machinery
    /// to move its data and attachments without drops. No answer or false refuses the move.
    /// A push-only block pushed in line moves with its block entity without the carries hook
    /// being asked, so no answer can keep it in place; push-only in the wrong direction refuses
    /// before the carries hook. Popped remains destruction with ordinary drops, and never asks
    /// the carries hook. The carries hook is asked only for an otherwise-pushable block on the
    /// default branch. Carrying also requires a live owned payload; raw-only or currently
    /// borrowed native payloads remain refused.
    #[hook(
        side = "both",
        contract = "replace",
        out = "reaction",
        scope = "block",
        key = "state",
        neoforge = "IBlockExtension.getPistonPushReaction"
    )]
    fn piston_push_reaction();
}
