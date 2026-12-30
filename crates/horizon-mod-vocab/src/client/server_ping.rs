//! A server's status as a client asks for it (`ServerStatusPinger`).

use crate::{AccessRefusal, NoBackend, Text};

/// How a ping of a server stands (`ClientHost::server_ping`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ServerPing {
    /// Sent, no answer yet.
    Pinging,
    /// The server answered.
    Answered(ServerStatus),
    /// No answer.
    Failed(ServerPingFailure),
}

/// What a server says about itself (`ServerStatus`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ServerStatus {
    /// The description (MOTD) the server list shows.
    pub description: Text,
    /// Players online and the most it takes; `None` when the server hides them.
    pub players: Option<ServerPlayerCount>,
    /// The version's name as the server gives it: "26.4.1", "Paper 26.4.1", or any text.
    pub version: String,
    /// The version's protocol number, 0 when the server gives none.
    pub protocol: i32,
    /// The round trip in milliseconds; `None` when the server gave its status but didn't answer
    /// the ping, or is so old that it answers only the legacy one.
    pub ping_ms: Option<u32>,
}

impl ServerStatus {
    /// A status, for a test of what a mod does with one.
    pub fn new(
        description: Text,
        players: Option<ServerPlayerCount>,
        version: impl Into<String>,
        protocol: i32,
        ping_ms: Option<u32>,
    ) -> Self {
        Self {
            description,
            players,
            version: version.into(),
            protocol,
            ping_ms,
        }
    }
}

/// `ServerStatus.Players`: numbers the server chose, so nothing says that they are true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ServerPlayerCount {
    /// Players online.
    pub online: i32,
    /// The most players it takes.
    pub max: i32,
}

impl ServerPlayerCount {
    /// `online` of `max` players.
    pub const fn new(online: i32, max: i32) -> Self {
        Self { online, max }
    }
}

/// Why a server gave no status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ServerPingFailure {
    /// The host name resolves to nothing, or the address isn't one.
    UnknownHost,
    /// Nothing answered in time, or not as a server does.
    NoAnswer,
}

/// Why [`ClientHost::ping_server`](crate::ClientHost) sent nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ServerPingRefusal {
    /// Neither a server of the player's list nor the one they are on. So a mod that knows an
    /// address can learn whether the player keeps it.
    NotListed,
    /// This server is being pinged, or was less than `SERVER_PING_SECONDS` ago.
    TooSoon,
    /// `MAX_SERVER_PINGS` servers are being pinged.
    TooMany,
    /// This game contacts no servers by itself (an automated run) or could not start the ping,
    /// or the call came from outside a client mod's callback.
    Unavailable,
}

impl std::fmt::Display for ServerPingRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotListed => "the server is not on the player's list",
            Self::TooSoon => "the server was pinged a moment ago",
            Self::TooMany => "too many servers are being pinged",
            Self::Unavailable => "server pings are unavailable in this context",
        })
    }
}

impl std::error::Error for ServerPingRefusal {}

impl NoBackend for ServerPingRefusal {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl AccessRefusal for ServerPingRefusal {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

/// Seconds before a server can be pinged again, all mods together.
pub const SERVER_PING_SECONDS: u64 = 5;
/// The most servers pinged at once, all mods together.
pub const MAX_SERVER_PINGS: usize = 8;
