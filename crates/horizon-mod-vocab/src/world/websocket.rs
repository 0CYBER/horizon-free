//! `websocket_open`, `websocket_send` and `websocket_close`: a client mod's WebSocket to a public host, with
//! events delivered later through `websocket_event` (`host/websocket.rs`).

/// An open WebSocket of a mod: unique in the running world, never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
// exhaustive: an opaque id the game builds and mods only compare and hand back
#[derive(horizon_mod_api_macros::Wire)]
pub struct WebSocketTicket(pub u64);

/// Why `websocket_open` did not start a connection. Nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WebSocketRefusal {
    /// The caller is not inside a mod's hook, so no mod owns the connection.
    NotInMod,
    /// The calling mod's own manifest does not declare `[native] websocket`, or the game is not a client.
    NotPermitted,
    /// Not an absolute `ws` or `wss` URL with a host, or it carries a user name or password.
    InvalidUrl,
    /// The mod already has too many connections open or still connecting, or the client has no place left.
    TooMany,
}

/// Why a WebSocket call or connection failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WebSocketError {
    /// The caller is not inside a mod's hook.
    NotInMod,
    /// The calling mod's own manifest does not declare `[native] websocket`, or the game is not a client.
    NotPermitted,
    /// The ticket is not an open connection of the calling mod.
    NotFound,
    /// The connection is closing or closed.
    Closed,
    /// A text or binary message is over the 1 MiB limit.
    TooLarge,
    /// Too many outgoing messages are waiting for the connection to send.
    Busy,
}

/// One message a mod sends on a WebSocket.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WebSocketMessage {
    /// A text message.
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
}

/// What happened on a WebSocket, told through `websocket_event`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum WebSocketEvent {
    /// The connection and WebSocket handshake completed.
    Open,
    /// A text message arrived.
    Text {
        /// The message's text, at most 1 MiB.
        text: String,
    },
    /// A binary message arrived.
    Binary {
        /// The message's bytes, at most 1 MiB.
        data: Vec<u8>,
    },
    /// The connection closed, cleanly or not. `code` is the WebSocket close code (1000 for a local close,
    /// 1006 when the connection broke).
    Closed {
        /// The close code.
        code: u16,
        /// The close reason, empty when none was given.
        reason: String,
    },
    /// The connection could not be established (bad TLS, DNS, connection or upgrade).
    Failed,
}

/// The largest text or binary message a `websocket_event` delivers or `websocket_send` accepts.
pub const MAX_WEBSOCKET_MESSAGE: usize = 1 << 20;
