use super::*;

#[allow(dead_code)] // Firing call site lands in a follow-up PR.
impl Game<'_> {
    /// The server answered a recipe click with missing items and the client
    /// is about to draw ghosts for a mod menu's own layout. Listeners may
    /// add, change, or clear `ghosts`; unresolvable or hidden-slot ghosts
    /// are dropped and the list is capped.
    pub(in crate::game) fn native_recipe_book_ghost(
        &mut self,
        menu: &str,
        recipe: &str,
        ghosts: &mut Vec<(i32, ItemStack)>,
    ) {
        self.fire_recipe_book_ghost(menu, recipe, ghosts);
    }
}
