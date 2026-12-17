//! The `menu_slot_changed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Non-result input slots of a backed blockless mod menu changed: called once per
    /// committed click or backing write with `changes` in ascending container slot order,
    /// `context` holding the menu's player, optional position and post-change container
    /// snapshot, and `writes` to collect any slot updates (such as computing or clearing a
    /// take-only result slot).
    ///
    /// Runs on the server with the read-only `Host`, inside the click's or backing write's
    /// transaction: any requested write that targets an out-of-range or unbacked slot,
    /// carries an unconvertible or zero-count stack, or cannot be applied to its backing
    /// storage rolls back the entire click or write. Result slots and the hook's own writes
    /// never trigger `menu_slot_changed`.
    #[hook(
        side = "server",
        contract = "collect",
        out = "writes",
        scope = "menu",
        key = "menu",
        host = "read",
        cancellable = false,
        neoforge = "none (NeoForge has no such event)"
    )]
    fn menu_slot_changed(
        menu: &str,
        changes: &[MenuSlotChange],
        context: &MenuSlotContext,
        writes: &mut Vec<MenuSlotWrite>,
    );
}
