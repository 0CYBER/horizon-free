//! The `recipe_book_place` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A player clicked a recipe in the recipe book of a mod menu whose layout
    /// is the mod's own, on the server. The game already checked spectator,
    /// open window, menu validity, book ownership and placeability. Listeners
    /// move ingredients through the existing grid placement helper and answer
    /// whether items were missing. No listener refuses the click.
    #[hook(
        side = "server",
        contract = "listen",
        scope = "menu",
        key = "menu",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn recipe_book_place();
}
