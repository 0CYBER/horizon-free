//! The `client_chat_display` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// How one retained chat message is shown: asked before the chat is drawn, once for each
    /// message when it is added and again when it is replaced, repeated or deleted, and for
    /// every message after `refresh_chat_display`. `id`, `added` and `text` are as
    /// `client_chat_messages` reads them; `display` starts as the message is stored, and a
    /// later listener sees what an earlier one set. Set `hidden`, `repeats`, `text` or `tint`.
    /// The history, the log and what `client_chat_received` saw are not changed, so showing a
    /// message as stored again brings it back.
    /// Client-side.
    #[hook(
        side = "client",
        contract = "collect",
        out = "display",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn client_chat_display(id: u64, added: u64, text: &Text, display: &mut ChatDisplay);
}
