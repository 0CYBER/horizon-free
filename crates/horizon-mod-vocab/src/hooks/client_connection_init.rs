//! The `client_connection_init` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A client connection finished configuration and its play handler is
    /// initialized (Fabric's `ClientPlayConnectionEvents.INIT`): before the
    /// play login is accepted, so before `client_player_logging_in`
    /// (Fabric's JOIN) and before any level or local player exists for this
    /// connection. It fires once per connection, single player included,
    /// and again when a proxy sends the client back through configuration
    /// and play begins anew, with `reconfigured` set; the first play phase
    /// of a connection has `reconfigured` clear. `external_server`
    /// distinguishes a multiplayer connection from the integrated server.
    /// A connection that drops during configuration never fires it, and
    /// `client_player_logging_out` (Fabric's DISCONNECT) remains the
    /// teardown moment. Client-side; a listener prepares its own
    /// per-connection state here and reads no world handles, as none exist
    /// yet for this connection.
    #[hook(
        side = "client",
        contract = "listen",
        fabric = "ClientPlayConnectionEvents.INIT",
        cancellable = false
    )]
    fn client_connection_init();
}
