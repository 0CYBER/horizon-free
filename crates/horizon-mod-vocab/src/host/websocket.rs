//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;

/// The client host's WebSocket methods, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait WebsocketClientHost {
    /// Side: client.
    /// Opens a WebSocket to `url` and returns at once. Events arrive later, to this mod only, through
    /// `Hooks::websocket_event` with the returned ticket and `token`, at the start of a later client tick.
    ///
    /// Nothing is allowed by default. The call needs `[native] websocket = true` in the native package the game
    /// loaded for the calling mod (native mods only). Only public `ws`/`wss` hosts are reached; a local address or
    /// a name resolving to one fails with nothing sent. At most four connections
    /// per mod and 32 across all mods may be open or connecting at once.
    ///
    /// Refused with `NotInMod` outside a mod's hook, `NotPermitted` without the package's declaration (also on a
    /// server and for an unidentified caller), `InvalidUrl` for anything but an absolute `ws` or `wss` URL
    /// without a user name or password, and `TooMany` when the mod's or client's connection limit is reached.
    #[access(ClientSetup)]
    fn websocket_open(
        &mut self,
        _url: &str,
        _token: u64,
    ) -> Result<WebSocketTicket, WebSocketRefusal>;

    /// Side: client.
    /// Queues `message` on the connection `socket`, opened by the calling mod. A message over 1 MiB is
    /// `TooLarge`; a full outgoing queue is `Busy`; a closed or unknown connection is `Closed`/`NotFound`.
    #[access(ClientSetup)]
    fn websocket_send(
        &mut self,
        _socket: WebSocketTicket,
        _message: &WebSocketMessage,
    ) -> Result<(), WebSocketError>;

    /// Side: client.
    /// Requests a clean close of the connection `socket`, opened by the calling mod. `Closed` arrives through
    /// `websocket_event` once the close completes, unless the connection had already ended.
    #[access(ClientSetup)]
    fn websocket_close(&mut self, _socket: WebSocketTicket) -> Result<(), WebSocketError>;
}
