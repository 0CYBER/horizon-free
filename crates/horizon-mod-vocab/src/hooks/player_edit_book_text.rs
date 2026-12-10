//! The `player_edit_book_text` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The text of a server player's book edit or signing, after `player_edit_book` let the edit
    /// through and before it is applied: `page_texts` holds the pages and `title` the title of a
    /// signing (None for an edit), both as the player's packet sent them. Set `cancel` to drop
    /// the edit: the book stays as it was. Server-side, with the player's state swapped in.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (NeoForge has no such event; Bukkit's PlayerEditBookEvent)",
        cancellable = true
    )]
    fn player_edit_book_text();
}
