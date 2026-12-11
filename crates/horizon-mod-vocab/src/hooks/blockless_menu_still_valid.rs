//! The `blockless_menu_still_valid` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Whether a player's blockless menu of a mod menu type (opened from an item or
    /// command via `Slots::Native`) stays open (`AbstractContainerMenu.stillValid`).
    /// Asked on the server each tick a player has the menu open, and before each
    /// click on it. `pos` is `None` for a blockless menu (or `Some([x, y, z])` if an
    /// optional position was supplied when opened), `menu` names the menu type, and
    /// `valid` starts `true`. A part that leaves `valid` alone keeps the menu open;
    /// set `valid` to `false` to close it (for example when a backpack leaves the
    /// player's inventory). Vanilla menu types are never asked, and every menu still
    /// closes when its player dies, respawns, changes dimension or disconnects. Runs
    /// in the restricted loop context; answer from the event and context alone, and
    /// fast.
    #[hook(
        side = "server",
        contract = "listen",
        scope = "menu",
        key = "menu",
        context = "loop",
        target = "horizon_client_lib::lan::menu::native_blockless_menu_still_valid",
        neoforge = "none (vanilla AbstractContainerMenu.stillValid, which each menu overrides)"
    )]
    fn blockless_menu_still_valid();
}
