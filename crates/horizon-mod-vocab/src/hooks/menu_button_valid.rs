//! The `menu_button_valid` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Whether a menu owner accepts a button id before `menu_button` runs, on
    /// the server. Owners choose their own ids; there is no shared numeric
    /// range.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        scope = "block_entity",
        key = "entity",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn menu_button_valid();
}
