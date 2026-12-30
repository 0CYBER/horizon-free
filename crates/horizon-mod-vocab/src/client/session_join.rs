//! `session_join`: the types of a client mod's Mojang `joinServer`, which never gives the mod the access token.

/// A join a mod asked for: unique in the running game, never reused; the same value comes back in
/// `client_session_joined`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
// exhaustive: an opaque id the game builds and mods only compare and hand back
#[derive(horizon_mod_api_macros::Wire)]
pub struct SessionJoinTicket(pub u64);

/// The longest input `session_join` takes, in bytes.
pub const MAX_SESSION_JOIN_INPUT: usize = 256;

/// Why `session_join` did not start. Nothing was sent and the player was not asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SessionJoinRefusal {
    /// The caller is not inside a mod's hook, so no mod owns the answer.
    NotInMod,
    /// The calling mod's own manifest does not declare `[native] session_join`, or the game is not a client.
    NotPermitted,
    /// No Microsoft account is signed in (offline play).
    NotSignedIn,
    /// No world is open.
    NotInWorld,
    /// The input is empty or longer than `MAX_SESSION_JOIN_INPUT` bytes.
    InvalidInput,
    /// The player answered No to this mod since the game started.
    Declined,
    /// Another join is waiting for the player's answer or for the session service.
    Busy,
    /// This mod's last join was sent less than 30 seconds ago, or any mod's less than 10 seconds ago.
    RateLimited,
}

/// How a join that was started ended.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SessionJoinOutcome {
    /// The session service accepted the join. The mod's own service can now ask Mojang's `hasJoined` for `name`
    /// and `server_id`.
    Joined {
        /// The signed-in account's name.
        name: String,
        /// The server ID that was joined: derived from the mod's ID and input, as `session_join` documents.
        server_id: String,
    },
    /// The player answered No.
    Declined,
    /// The session service refused the join or was not reached.
    Failed,
}
