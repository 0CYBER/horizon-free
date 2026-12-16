use super::*;

#[allow(dead_code)] // Firing call site lands in a follow-up PR.
impl Game<'_> {
    /// A player clicked a recipe in the book of a mod menu whose layout is
    /// the mod's own, on the server. The game has already checked spectator,
    /// open window, menu validity, book ownership, and placeability. Set
    /// `missing` when ingredients were missing; no listener refuses the click.
    pub(in crate::game) fn native_recipe_book_place(
        &mut self,
        player: u128,
        menu: &str,
        recipe: &str,
        all: bool,
        missing: &mut bool,
    ) {
        self.fire_recipe_book_place(player, menu, recipe, all, missing);
    }
}
