use super::*;

impl Game<'_> {
    /// A server player tries to take a book by button or slot click.
    pub(in crate::game) fn native_player_take_lectern_book_pre(
        &mut self,
        player: PlayerRef,
        lectern: BlockEntityRef,
        book: &ItemStack,
        canceled: &mut bool,
    ) {
        self.fire_player_take_lectern_book_pre(player, lectern, book, canceled);
    }
}
