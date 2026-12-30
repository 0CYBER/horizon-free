//! The `player_take_lectern_book_pre` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// A server player tries to take a book by button or slot click. It is
    /// still on the lectern. Cancel to leave it there, without adding it to
    /// the player's inventory or dropping it. Reading and turning pages never
    /// ask. A successful removal is announced by `player_take_lectern_book`.
    #[notes = r#"## Keeping a book on a lectern

A library mod can let anyone turn pages and reserve Take Book for librarians.
In `player_take_lectern_book_pre`, check `event.player`, `event.lectern.position(host)`
and `event.book`. Returning `Flow::Cancel` leaves the book on the lectern.
The server also refuses a stale take if a listener replaces the book or closes
the menu. The existing `player_take_lectern_book` notice follows a successful removal."#]
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn player_take_lectern_book_pre();
}
