//! The `recipe_book_changed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The client's recipe book entries have changed (added, replaced, removed, or renumbered),
    /// including on join, on recipe reload, and when recipes arrive from the server.
    /// From now on `recipe_book_ids` returns the new numbering. Client-side.
    #[hook(side = "client", contract = "listen", neoforge = "RecipeBookChangedEvent")]
    fn recipe_book_changed();
}
