use super::*;

impl Game<'_> {
    /// The text of a server player's book edit or signing, after `player_edit_book` let the edit
    /// through and before it is applied: `page_texts` holds the pages and `title` the title of a
    /// signing (None for an edit), both as the player's packet sent them. Set `cancel` to drop
    /// the edit: the book stays as it was. Server-side, with the player's state swapped in.
    pub(in crate::game) fn native_player_edit_book_text(
        &mut self,
        player: u128,
        name: &str,
        page_texts: &[String],
        title: Option<&str>,
        cancel: &mut bool,
    ) {
        self.fire_player_edit_book_text(player, name, page_texts, title, cancel);
    }
}
