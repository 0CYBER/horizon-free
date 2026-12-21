//! The `prepare_item_craft_result` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server prepared a crafting result for `player`. `pos` is the table or
    /// None for the inventory. `inputs` is the grid in row order, empty cells included.
    /// `result` starts with the recipe output or the answer to `prepare_item_craft`.
    /// Each listener may replace it or clear it with None before the player can take it.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)",
        paper = "PrepareItemCraftEvent"
    )]
    fn prepare_item_craft_result();
}
