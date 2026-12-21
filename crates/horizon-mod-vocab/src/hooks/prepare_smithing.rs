//! The `prepare_smithing` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0326

pub trait Hooks {
    /// Supply a result when no smithing recipe matched. To change or clear an existing result, use `prepare_smithing_result`.
    #[hook(
        side = "server",
        contract = "replace",
        out = "result",
        neoforge = "none (NeoForge has no such event)",
        paper = "PrepareSmithingEvent"
    )]
    fn prepare_smithing();
}
