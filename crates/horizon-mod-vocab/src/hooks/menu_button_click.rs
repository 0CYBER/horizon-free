//! The `menu_button_click` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A player pressed a mod menu's button (`clickMenuButtonClick`), on the server.
    /// Runs for both block-backed and blockless mod menus, routed to the open
    /// menu's `MenuPart`. For a block-backed menu, `entity` is `Some` (out of
    /// the world during the call) and `context.pos` is its block position; for
    /// a blockless menu, `entity` is always `None` even when an optional
    /// `context.pos` was supplied. Mods may change `entity` (when present) and
    /// the clicking player's carried stack.
    #[hook(
        side = "server",
        contract = "listen",
        scope = "menu",
        key = "menu",
        neoforge = "none (NeoForge has no such event; vanilla AbstractContainerMenu.clickMenuButtonClick)"
    )]
    fn menu_button_click();
}
