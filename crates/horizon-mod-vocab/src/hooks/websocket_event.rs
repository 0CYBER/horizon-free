//! The `websocket_event` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Something happened on a WebSocket the mod opened with `websocket_open`: the handshake completed, a text
    /// or binary message arrived, the connection closed, or it could not be established. At the start of a later
    /// client tick; a tick hands over a bounded batch. `ticket` is the value `websocket_open` returned and `token`
    /// the value it was given. Only mod `owner`, the one that opened the connection, hears it. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        owner = "owner",
        neoforge = "none",
        cancellable = false
    )]
    fn websocket_event();
}
