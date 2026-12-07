//! The `player_login_start` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A client sent Login Start: the first moment the server knows the name
    /// it wants to play under. Nothing has been done for it yet: no encryption
    /// request, no Mojang session lookup, no proxy forwarding query, no
    /// whitelist or ban check. `address` is the IP the connection comes from
    /// (behind a proxy, the proxy's), empty for an integrated server's own
    /// player; `name` is the name the client sent, already one vanilla allows,
    /// but not yet proven to be the client's; `protocol` is the version its
    /// handshake stated; `host` is the host name it connected to, after any
    /// `player_handshake` rewrite (the part before its first NUL, empty when
    /// it stated none). Set `cancel` to
    /// refuse: the client is disconnected with `reason` (a plain
    /// "Disconnected" if it is left unset).
    ///
    /// It runs on the connection's thread and has no host: answer from the
    /// arguments and the mod's own state alone, and do not block. Once for each
    /// login or transfer connection that reaches Login Start, after
    /// `player_handshake`.
    #[notes = r#"## Player login start

- **`player_login_start(address, name, protocol, host, cancel, reason)`**: a login's name, before encryption and the Mojang lookup. For name filters, join checks and anything else that should turn a bot away before it costs a session-server request. It runs on the connection thread with no host. The name is only what the client claims: `player_login` hears the authenticated profile later."#]
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (NeoForge has no login start event)",
        paper = "none (Paper's AsyncPlayerPreLoginEvent comes after authentication)",
        target = "horizon_client_lib::lan::conn::native_player_login_start"
    )]
    fn player_login_start();
}
