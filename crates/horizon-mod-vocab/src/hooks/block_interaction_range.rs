//! The `block_interaction_range` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Whether `player` is within interaction reach of the block at `pos`
    /// (`Player.isWithinBlockInteractionRange`). Fired on the server where it
    /// checks a block's reach: block use, break/dig and pick-block requests
    /// (`buffer` 1.0), and the still-valid reach of open containers, crafting
    /// tables, stations, lecterns and sign editors (`buffer` 4.0), for both
    /// guests and the world's own player. `within` arrives with the game's
    /// answer; set it to `true` to let the player reach a farther block, or
    /// `false` to refuse one in reach. Runs in the loop context; answer from
    /// the event and `context` alone, and fast.
    #[hook(
        side = "server",
        contract = "listen",
        context = "loop",
        target = "horizon_client_lib::lan::guest::native_block_interaction_range",
        neoforge = "none (vanilla Player.isWithinBlockInteractionRange)"
    )]
    fn block_interaction_range();
}
