//! Hover text for a menu type's blockless screen.

pub trait Hooks {
    /// Push tooltip lines for `menu`'s `menu_screen` when no item is under the
    /// cursor. Empty slots may have hints. `at` and `data` are as in
    /// `menu_screen_click`. A block's own screen uses `screen_tooltip` instead.
    #[hook(
        side = "client",
        contract = "collect",
        out = "lines",
        scope = "menu",
        key = "menu",
        neoforge = "none (a screen registered with RegisterMenuScreensEvent supplies its own tooltips)"
    )]
    fn menu_screen_tooltip();
}
