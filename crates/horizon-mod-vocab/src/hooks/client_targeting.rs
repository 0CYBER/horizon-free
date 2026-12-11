//! The `client_targeting` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The crosshair targets a hangable candidate entity: `kind` is `"painting"`,
    /// `"item_frame"` or `"glow_item_frame"` and `id` its network id. Fired for
    /// every candidate *before* the ray is checked against the entity (and on
    /// repeated targeting queries), so a listener can set `canceled` to `true`
    /// to skip it and let the look continue to the block behind.
    /// Client-side, fired from `Game::painting_hit` and `Game::frame_hit`.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (client-side targeting filter)"
    )]
    fn client_targeting();
}
