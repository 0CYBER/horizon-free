//! The `player_login_refused` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A dedicated server refused a login because a ban lists the player (`banned-players.json`)
    /// or the address they connect from (`banned-ips.json`): `player` and `name` are who tried,
    /// `address` their IP and `ban` the entry that refused them. Answer the text their client
    /// shows instead of vanilla's (`multiplayer.disconnect.banned.reason` and its expiry line):
    /// a ban screen with the ban's id, the time left or how to appeal. The first mod to answer
    /// wins. The refusal stands either way and the ban file is not changed. Fired on the server
    /// thread while the connection waits, before `player_login` and with no player in the world;
    /// a connection not answered within five seconds gets vanilla's text.
    #[hook(
        side = "server",
        contract = "replace",
        out = "message",
        neoforge = "none (NeoForge has no login event before the ban check)",
        paper = "AsyncPlayerPreLoginEvent"
    )]
    fn player_login_refused();
}
