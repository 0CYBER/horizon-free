//! Drawing for a menu type's blockless screen.

pub trait Hooks {
    /// Draw on `menu`'s `menu_screen` after the panel and slot frames but before
    /// labels and items. `origin` is the panel's top left in GUI pixels. `data`
    /// holds the menu's synced data slots and may be empty. A block's own screen
    /// uses `screen_draw` instead.
    #[hook(
        side = "client",
        contract = "listen",
        scope = "menu",
        key = "menu",
        neoforge = "none (a screen registered with RegisterMenuScreensEvent draws itself)"
    )]
    fn menu_screen_draw();
}
