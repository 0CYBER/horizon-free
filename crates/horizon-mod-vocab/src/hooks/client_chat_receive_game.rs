//! The `client_chat_receive_game` hooks and helpers: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: append

pub trait Hooks {
    /// Every non-overlay received line (player, disguised, system game
    /// message), fired after the combined `client_chat_received` hook on its
    /// result. Replace `message` or set `cancel`; the narrator still says the
    /// original. A cancel from the combined hook means this hook is not asked.
    /// Field meanings follow `client_chat_received`: `system` marks a system
    /// message, `sender` is the player's UUID (0 for system and disguised),
    /// `chat_type` is the bound chat type's registry name (`None` for a
    /// system message or an inline chat type), and `player_message` is the
    /// signed player message (`None` for system and disguised). Fabric splits
    /// allow and modify into separate events, and player-chat receive has no
    /// modify there; here one hook does both, and it can edit player lines as
    /// the combined hook already could.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        fabric = ["ClientReceiveMessageEvents.ALLOW_CHAT", "ClientReceiveMessageEvents.ALLOW_GAME", "ClientReceiveMessageEvents.MODIFY_GAME"],
        cancellable = true
    )]
    fn client_chat_receive_game(
        system: bool,
        sender: u128,
        chat_type: Option<&str>,
        player_message: Option<&PlayerChatInfo>,
        message: &mut Text,
        cancel: &mut bool,
    );
}
