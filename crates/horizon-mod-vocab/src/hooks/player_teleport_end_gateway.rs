//! The `player_teleport_end_gateway` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0315

pub trait Hooks {
    /// A server player is about to travel through an End gateway at `gateway`. Read
    /// `LevelRef::end_gateway_target` on the player's level for the exit or search start.
    /// Set `cancel` to leave them at the entrance without starting the cooldown. Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (NeoForge has no such event)",
        cancellable = true
    )]
    fn player_teleport_end_gateway();
}
