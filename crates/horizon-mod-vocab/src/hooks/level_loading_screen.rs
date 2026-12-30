//! The `level_loading_screen` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A change of dimension is about to show its loading screen: a portal, a teleport to
    /// another level, or a respawn into one. Return `Flow::Cancel` to leave the screen
    /// undrawn, so the new level and the HUD show while it loads. Only the drawing changes:
    /// the player is held still, the load waits for the same things, and the server is sent the same
    /// packets at the same points. `from` and `to` are the dimensions' ids, `reason` which of
    /// vanilla's three screens it would be and `cause` whether the player died or travelled.
    /// A key that opens a menu does what it does behind the drawn screen, so the menu is seen.
    /// Asked once, as the change starts; not for joining a world, for a respawn or a teleport
    /// within one dimension, during replay playback, or for a travel into a viewed level,
    /// which shows no screen. A screen from `register_dimension_transition_screen` is left
    /// undrawn too. Client-side.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        cancellable = true,
        neoforge = "none (ScreenEvent.Opening; the loading screen is no screen of the game's)"
    )]
    fn level_loading_screen();
}
