//! The `menu_slot_changed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Non-result slots of an open mod menu changed, on the server. One batch
    /// per action in ascending slot order, carrying the viewing player, the
    /// backing block position where there is one, and a read-only snapshot
    /// after the change. Listeners answer with result-slot writes applied
    /// atomically and never reported again.
    #[hook(
        side = "server",
        contract = "listen",
        scope = "menu",
        key = "menu",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn menu_slot_changed();
}
