//! The `client_chat_receive_overlay` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: append

pub trait Hooks {
    /// System overlay (action bar) lines only, fired after the combined
    /// `client_chat_received` hook on its result. Replace `message` or set
    /// `cancel`; the narrator still says the original. A cancel from the
    /// combined hook means this hook is not asked. Fabric splits allow and
    /// modify into separate events; here one hook does both.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        fabric = ["ClientReceiveMessageEvents.ALLOW_GAME", "ClientReceiveMessageEvents.MODIFY_GAME"],
        cancellable = true
    )]
    fn client_chat_receive_overlay(
        message: &mut Text,
        cancel: &mut bool,
    );
}
