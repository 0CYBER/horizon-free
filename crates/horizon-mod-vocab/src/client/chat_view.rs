//! How far the chat is scrolled, read and set by a client mod.

/// The chat's scroll, read with `ClientSession::client_chat_scroll`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientChatScroll {
    /// Wrapped lines scrolled up from the newest; 0 at the bottom
    /// (`ChatComponent.chatScrollbarPos`).
    pub lines: u32,
    /// A message came while scrolled up with the chat focused
    /// (`ChatComponent.newMessageSinceScroll`).
    pub new_lines: bool,
}

impl ClientChatScroll {
    /// A scroll of `lines` lines.
    pub fn new(lines: u32, new_lines: bool) -> Self {
        Self { lines, new_lines }
    }
}

/// Why `ClientHost::set_chat_scroll` or `set_chat_peek` changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ChatViewError {
    /// No client world is open.
    NotInWorld,
}

impl crate::NoBackend for ChatViewError {
    /// No game: no world.
    fn no_backend() -> Self {
        Self::NotInWorld
    }
}
