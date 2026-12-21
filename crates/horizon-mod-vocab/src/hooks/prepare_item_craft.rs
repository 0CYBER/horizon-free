//! The `prepare_item_craft` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0324

pub trait Hooks {
    /// Supply a result when no crafting recipe matched. To change or clear an existing result, use `prepare_item_craft_result`.
    #[hook(
        side = "server",
        contract = "replace",
        out = "result",
        neoforge = "none (NeoForge has no such event)",
        paper = "PrepareItemCraftEvent"
    )]
    fn prepare_item_craft();
}
