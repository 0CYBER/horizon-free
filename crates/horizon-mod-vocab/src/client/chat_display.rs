//! The retained chat messages and how a mod has each shown (`client_chat_display`). The chat's
//! history is never changed: these only say how a message is drawn.

use crate::Text;

/// One message the chat retains, read with `ClientSession::client_chat_messages`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientChatMessage {
    /// The message's number in this chat, the same while it is retained and never reused.
    pub id: u64,
    /// The GUI tick it was added, or last replaced or repeated.
    pub added: u64,
    /// Its text as stored, whatever `client_chat_display` shows.
    pub text: Text,
}

impl ClientChatMessage {
    /// A message from its parts.
    pub fn new(id: u64, added: u64, text: Text) -> Self {
        Self { id, added, text }
    }
}

/// How one chat message is shown. [`ChatDisplay::new`] is as stored.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ChatDisplay {
    /// Leave the message out of the chat; it stays in the history.
    pub hidden: bool,
    /// The repeat count, in place of the chat's own: "(xN)" after it above 1, none at 1.
    /// 0 keeps the chat's own.
    pub repeats: u32,
    /// Show this in place of the message's text.
    pub text: Option<Text>,
    /// The background colour of its lines, `0xRRGGBB`, at the chat's background opacity.
    pub tint: Option<u32>,
}

impl ChatDisplay {
    /// Shown as stored.
    pub fn new() -> Self {
        Self::default()
    }
}
