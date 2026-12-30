//! The `screen_init_post` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A screen was observed opening or changing rectangle, at most once per frame
    /// (`ScreenEvent.Init.Post`). Each menu the server opens is a new screen, also one of the
    /// type already open.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "ScreenEvent.Init.Post",
        cancellable = false
    )]
    fn screen_init_post();
}
