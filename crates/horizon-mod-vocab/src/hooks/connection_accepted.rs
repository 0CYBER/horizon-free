//! The `connection_accepted` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A server's listener accepted a connection and has read nothing from it
    /// yet: no handshake, no status request, no login. `address` is the IP the
    /// connection comes from (an IPv4 peer of a dual-stack listener reads as
    /// its IPv4 address; behind a proxy it is the proxy's). Return
    /// `Flow::Cancel` and the connection is closed at once, with no reply and
    /// no thread of its own. For refusing a flood before it costs anything:
    /// every connection is asked, status pings and the legacy ping included,
    /// and one past the connection limit too. An integrated server's own
    /// player does not come through the listener and is not asked.
    ///
    /// It runs on the listener's thread and has no host: answer from the
    /// address and the mod's own state alone, and return quickly, because no
    /// other connection is accepted while it runs. A listener that panics, or a
    /// wasm listener whose call is refused (its mod busy for too long) or
    /// traps, is skipped by this hook for the rest of the session and the
    /// connection is let in.
    #[notes = r#"## Connection accepted

- **`connection_accepted(address, cancel)`**: every socket the server's listener accepts, before a byte of it is read. For connection throttles and address blocks. It runs on the listener's thread with no host, so a slow listener slows every new connection; a server with no mod that hears it pays one atomic load per connection."#]
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        isolate = true,
        neoforge = "none (NeoForge has no connection event)",
        paper = "none (Paper has no event before the handshake)",
        target = "horizon_client_lib::lan::conn::native_connection_accepted"
    )]
    fn connection_accepted();
}
