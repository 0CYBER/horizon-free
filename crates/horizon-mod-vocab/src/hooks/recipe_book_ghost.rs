//! The `recipe_book_ghost` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server answered missing items and the client is about to draw
    /// recipe ghosts for a mod menu whose layout is the mod's own. Listeners
    /// receive the game's own ghosts for the layout and may add, change or
    /// clear them; unresolvable or hidden-slot ghosts are dropped at the
    /// stated cap.
    #[hook(
        side = "client",
        contract = "listen",
        scope = "menu",
        key = "menu",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn recipe_book_ghost();
}
