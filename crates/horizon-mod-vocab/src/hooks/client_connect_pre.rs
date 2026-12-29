//! The client_connect_pre hook, read by the mod API generator.

pub trait Hooks {
    /// The client is about to join a server (`ConnectScreen.startConnecting`).
    /// Runs once per attempt, before the connector starts, even if resolving
    /// the address or logging in will fail. This includes Direct Connection,
    /// saved servers, LAN, quick play, retries and transfers. Server list
    /// status pings and local connections to the integrated server skip it.
    ///
    /// `address` is the chosen address with friend-invite secrets redacted.
    /// `name` is the selected server's display name, omitted for invites. Each
    /// listener sees the original target. Only cancellation is written back.
    /// Return `Flow::Cancel` to stay on the current menu. A transfer has
    /// already lost the old connection, so cancelling it leaves the server.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (before ClientPlayerNetworkEvent.LoggingIn)",
        cancellable = true
    )]
    fn client_connect_pre();
}
