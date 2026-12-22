//! The `client_chat_send` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: append

pub trait Hooks {
    /// Fabric-shaped send contract, fired after the combined `client_chat` hook
    /// on its result. Typed chat from the chat screen only, at the same firing
    /// point as `client_chat`. Edit `message` or set `cancel` to block.
    /// `original_message` is as typed, before any hook edited it. A cancel
    /// from the combined hook means this hook is not asked. Fabric splits
    /// allow and modify into separate events, and each listener sees only the
    /// text; here one hook does both and also passes `original_message`.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        fabric = ["ClientSendMessageEvents.ALLOW_CHAT", "ClientSendMessageEvents.MODIFY_CHAT"],
        cancellable = true
    )]
    fn client_chat_send(
        original_message: &str,
        message: &mut String,
        cancel: &mut bool,
    );
}
