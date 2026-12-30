//! The `player_open_sign_pre` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server is about to let `player` edit `sign`. `front` selects the
    /// front or back text. `placed` is true for the first edit offered on
    /// placement and false for an interaction with an existing sign. Cancel
    /// to leave the editor closed without granting permission to update the
    /// text. A placed sign stays in the world.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn player_open_sign_pre();
}
