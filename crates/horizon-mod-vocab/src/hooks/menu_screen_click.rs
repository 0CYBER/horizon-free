//! Controls for a menu type's blockless screen.

pub trait Hooks {
    /// A press outside the slots of `menu`'s `menu_screen`. `at` is in GUI pixels
    /// from the panel's top left, `right` distinguishes a right press from a left
    /// one, and `data` is as in `menu_screen_draw`. Return a button id to consume
    /// the press and send `ContainerButtonClick` to the server, or `None` to pass
    /// it on. A block's own screen uses `screen_click` instead.
    #[hook(
        side = "client",
        contract = "replace",
        out = "button",
        scope = "menu",
        key = "menu",
        neoforge = "none (a screen registered with RegisterMenuScreensEvent handles its own clicks)"
    )]
    fn menu_screen_click();
}
