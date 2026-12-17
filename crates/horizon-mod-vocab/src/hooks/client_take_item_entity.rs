//! The `client_take_item_entity` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A pickup packet arrived for a tracked entity on the client
    /// (`ClientboundTakeItemEntityPacket`, `ClientPacketListener.handleTakeItemEntity`),
    /// heard before the client plays the pickup sound, starts the pickup particle, and
    /// shrinks or removes `collected`. Fires for any tracked collected entity (dropped
    /// items, experience orbs, arrows, tridents) taken by this player, another player, or
    /// a mob, on any server. `collector` is `None` when the client does not track the
    /// collecting entity (vanilla falls back to this player for the particle). `amount`
    /// is the packet's count. Does not fire when `collected` is not tracked by this
    /// client. Client-side.
    #[notes = r#"## Client take item entity

`client_take_item_entity` fires in `ClientPacketListener.handleTakeItemEntity` before the client plays the pickup sound, spawns the pickup particle, or removes `collected`, so `host.entity(collected.id())` still resolves it inside the listener. It runs only for a `collected` entity this client tracks; `collector` is `None` when the client does not track the collector."#]
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no event here; mods mixin into ClientPacketListener.handleTakeItemEntity)",
        fabric = "none (mods mixin into ClientPacketListener.handleTakeItemEntity)"
    )]
    fn client_take_item_entity();
}
