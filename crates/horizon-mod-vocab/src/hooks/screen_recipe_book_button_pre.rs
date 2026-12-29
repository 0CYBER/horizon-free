//! The `screen_recipe_book_button_pre` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// Before drawing the stock recipe book toggle in the inventory, crafting table,
    /// furnace, blast furnace or smoker, whether the book is open or closed.
    /// `screen` is the same `ScreenView` the screen mouse hooks receive. `rect` is
    /// the button's current `[x, y, width, height]` in GUI pixels.
    ///
    /// Draw a replacement with `draw` and return `Flow::Cancel` to skip the stock
    /// sprite, including its hover highlight. The button still takes input.
    /// To intercept mouse clicks, use `screen_mouse_button_pressed_pre` with these
    /// bounds. A cancelled screen or a mod screen's own toggle skips this hook.
    #[hook(side = "client", contract = "cancel", out = "canceled")]
    fn screen_recipe_book_button_pre();
}
