//! Mod container screen geometry and empty-slot GUI icons.

/// One slot in a mod [`Screen`]: its top-left `(x, y)` inside the screen panel
/// (`Slot.x`, `Slot.y`) and an optional GUI sprite drawn at 16 × 16 when the
/// displayed stack is empty (`Slot.getNoItemIcon`).
#[derive(Clone, Debug, Default, PartialEq)]
// exhaustive: mods build it with a literal and the game reads every field
#[derive(horizon_mod_api_macros::Wire)]
pub struct ScreenSlot {
    /// The slot's top-left `(x, y)` in GUI pixels relative to the screen origin.
    pub position: [f32; 2],
    /// Optional GUI sprite id (such as `minecraft:container/slot/helmet` or
    /// `mymod:container/slot/upgrade`) drawn at 16 × 16 when the slot has no
    /// displayed item. Resolved against the client GUI atlas when opening the
    /// screen; an unknown id refuses the screen with a diagnostic before drawing.
    pub no_item_icon: Option<String>,
}

/// A mod block's screen over its menu (`screen`): its size, where
/// each of the container's slots is (`Slot.x`, `Slot.y`, and its optional empty-slot
/// icon `Slot.getNoItemIcon`; none hides the slot, and so do slots past the list;
/// the server's menu does not have a hidden slot either, so clicks and shift-clicks
/// skip it), and the player inventory's first row (vanilla's is 84; the hotbar is
/// 58 below it) and left column, from its top left.
#[derive(Clone, Debug, Default, PartialEq)]
// exhaustive: mods build it with a literal and the game reads every field
#[derive(horizon_mod_api_macros::Wire)]
pub struct Screen {
    /// Vanilla's container screens are 176 wide.
    pub width: f32,
    /// The screen's height in GUI pixels; vanilla's is 166.
    pub height: f32,
    /// Each menu slot's geometry and optional empty-slot icon, or `None` to hide it.
    pub slots: Vec<Option<ScreenSlot>>,
    /// The y of the player inventory's first row; vanilla's is 84.
    pub inventory_y: f32,
    /// The inventory's left column (vanilla's is 8).
    pub inventory_x: f32,
    /// The x of the armour column (head to feet, 18 GUI pixels apart) when the
    /// menu declares `player_equipment`.
    pub armor_x: f32,
    /// The y of the armour column's top (helmet) slot when the menu declares
    /// `player_equipment`.
    pub armor_y: f32,
    /// The x of the off-hand slot when the menu declares `player_equipment`.
    pub offhand_x: f32,
    /// The y of the off-hand slot when the menu declares `player_equipment`.
    pub offhand_y: f32,
    /// The mod draws the title and the "Inventory" label itself
    /// (`screen_draw`); Horizon leaves them out.
    pub own_labels: bool,
    /// The mod draws its own background (`screen_draw`), so Horizon
    /// leaves out the plain panel and the slot frames.
    pub own_background: bool,
    /// The registered recipe book hosted beside this menu. Its declarations must
    /// target this menu; no panel is enabled until authoritative settings arrive.
    /// Leaving this unset keeps the screen without a recipe book.
    pub recipe_book: Option<crate::RecipeBookTypeKey>,
    /// Optional 20 × 18 recipe-book toggle position relative to this menu.
    /// The screen author reserves this area, as vanilla screen templates do.
    /// Without an anchor the engine uses an external gutter; if none fits,
    /// the book is refused with a diagnostic while the menu remains usable.
    pub recipe_book_toggle: Option<[f32; 2]>,
}
