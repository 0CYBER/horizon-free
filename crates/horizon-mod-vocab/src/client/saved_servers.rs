//! The servers the player saved on the Multiplayer screen (`ServerList`), for a client mod whose manifest asks
//! for them with `[native] saved_servers`.
use crate::{AccessRefusal, NoBackend};

/// One server on the player's Multiplayer list. The address is private player data: do not log it or send it
/// anywhere.
#[derive(Clone, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct SavedServer {
    /// The name the player sees on the list.
    pub name: String,
    /// The address as saved, `host` or `host:port`.
    pub address: String,
}

impl SavedServer {
    /// A server called `name` at `address`.
    pub fn new(name: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            address: address.into(),
        }
    }
}

/// Why a call on the saved servers did nothing: a code, never a message (no UI text).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum SavedServersError {
    /// The calling mod's own manifest does not declare `[native] saved_servers`, or the caller is unidentified;
    /// another mod's declaration does not count.
    NotPermitted,
    /// The player is changing the list right now: editing or deleting a saved server, or dragging one. Ask again
    /// later.
    Busy,
    /// The name is longer than 128 characters or has one the Add Server screen would not take (`§`, a control
    /// character).
    InvalidName,
    /// The address is longer than 128 characters or not one the Add Server screen would take.
    InvalidAddress,
    /// The list already shows a server with this name and address.
    AlreadySaved,
    /// The list shows no server with this name and address.
    NotFound,
    /// The server list file could not be read or written. It is left as it was.
    File,
    /// There is no list to ask: on a server, in a disallowed phase or without a game behind the host.
    Unavailable,
}

impl std::fmt::Display for SavedServersError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotPermitted => "the mod does not declare [native] saved_servers",
            Self::Busy => "the player is changing the server list",
            Self::InvalidName => "the server name is not valid",
            Self::InvalidAddress => "the server address is not valid",
            Self::AlreadySaved => "the server is already saved",
            Self::NotFound => "the server is not saved",
            Self::File => "the server list could not be read or written",
            Self::Unavailable => "saved servers are unavailable in this context",
        })
    }
}

impl std::error::Error for SavedServersError {}

impl NoBackend for SavedServersError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl AccessRefusal for SavedServersError {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}
