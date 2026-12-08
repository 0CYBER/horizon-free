//! The `player_move_check` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A server player's move is about to be refused by one of the server's movement checks,
    /// `reason` says which (`MoveFail`): they moved too quickly, the blocks stopped them short
    /// (moved wrongly), or the move would put them into a block (clipped). Set `allow` and the
    /// check is skipped: the move stands as the client sent it, with no correction and no log
    /// line (Paper's `PlayerFailMoveEvent#setAllowed`). Left alone, the move is refused as before.
    /// Asked once for each check a move fails, only while a mod listens, never for a move a mod's
    /// own `entity_move` decision refused, and not for the single-player owner or a player the
    /// checks do not apply to (a spectator, a sleeper, a vehicle passenger). The speed check
    /// (`TooQuickly`) comes first, as in vanilla, so it is asked before `entity_move` decides the
    /// move; the collision checks (`Wrongly`, `ClippedIntoBlock`) after it. It runs on the
    /// server thread while the move is handled: answer from the arguments and `context` alone,
    /// and fast. A mod that exempts players for a permission keeps its own set, filled when they
    /// log in, since no host is given. Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "allow",
        context = "loop",
        cancellable = true,
        neoforge = "none (vanilla ServerGamePacketListenerImpl move checks; NeoForge adds no event)",
        paper = "PlayerFailMoveEvent",
        target = "horizon_client_lib::move_gate::native_player_move_check"
    )]
    fn player_move_check();
}
