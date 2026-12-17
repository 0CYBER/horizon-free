//! The `use_animation` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0102

pub trait Hooks {
    /// `Item.getUseAnimation` of `stack`, for first- and third-person rendering
    /// and [`ItemStack::use_animation`]. `animation` arrives with the item's
    /// vanilla answer; mods may change it. A `Spear` override on an item
    /// without kinetic data is refused as `None`. Asked on both sides with a
    /// read-only host; answer from the stack and read-only host state alone.
    #[hook(
        side = "both",
        contract = "listen",
        scope = "item",
        key = "stack",
        host = "read",
        version = 2,
        neoforge = "none (vanilla Item.getUseAnimation; NeoForge adds no event or extension for it)"
    )]
    fn use_animation();
}
