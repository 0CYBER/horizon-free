//! Layout for a content menu that has no matching block-owned screen.

pub trait Hooks {
    /// Lay out a content menu opened without a matching mod block, keyed by its
    /// registered menu type. Place every container slot declared by that type.
    /// The server can move items into every slot of a blockless menu, so this
    /// layout must show them all. Leaving the answer empty closes the window.
    /// Use `menu_screen_draw`, `menu_screen_click` and `menu_screen_tooltip`
    /// on the same part for custom controls. Block-owned menus still use
    /// their block's screen hooks.
    #[hook(
        side = "client",
        contract = "replace",
        out = "screen",
        scope = "menu",
        key = "menu",
        neoforge = "RegisterMenuScreensEvent"
    )]
    fn menu_screen(menu: &str, screen: &mut Option<Screen>);
}
