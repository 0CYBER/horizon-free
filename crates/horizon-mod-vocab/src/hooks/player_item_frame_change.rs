//! The `player_item_frame_change` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0255

pub trait Hooks {
    /// A server player changed an item frame after its contents or rotation changed. `action` is
    /// `put`, `rotate`, `remove_item` or `break`. `item` is the item in the frame now for `put`
    /// and `rotate`, the item taken out for `remove_item`, and the item that was in the frame
    /// (dropped with it) for `break`; empty when there is none. `rotation` is the resulting step.
    /// Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn player_item_frame_change();
}
