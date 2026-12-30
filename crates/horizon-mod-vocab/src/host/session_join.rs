//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;

/// The client host's methods of the `session_join` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait SessionJoinClientHost {
    /// Side: client.
    /// Asks Mojang's session service to record that the signed-in player joins a server ID of the calling mod's
    /// own, so the mod's web service can check with `hasJoined` that the player owns the account. The mod never
    /// gets the access token. It returns at once; the answer comes later, to this mod only, through
    /// `Hooks::client_session_joined` with the returned ticket and `token`, at the start of a later client tick.
    ///
    /// The server ID is not the caller's to choose: it is SHA-1 over the bytes `horizon-mod-session-join/v1`,
    /// a zero byte, the calling mod's ID, a zero byte and `input`, written as Minecraft writes a server hash
    /// (signed, hexadecimal). `input` is 1 to `MAX_SESSION_JOIN_INPUT` bytes, such as a nonce from the mod's
    /// service, which derives the same value. So a mod cannot use this to finish a login to a Minecraft server
    /// or to another mod's or Horizon's own service as the player.
    ///
    /// The account has one join record. Another join by the same account, such as a login to a server or
    /// Horizon's own services, replaces this one, so ask `hasJoined` at once and be ready to start again. A
    /// join is not told when the world closes or the mod is turned off while it is on its way, although
    /// Mojang may have recorded it.
    ///
    /// Nothing is allowed by default. The call needs `[native] session_join = true` in the native package the
    /// game loaded for the calling mod (native mods only). The first join a mod asks for puts a question naming
    /// the mod to the player; the answer holds until the game closes. At most one join is pending, a mod may
    /// start one every 30 seconds and all mods together one every 10, counted from when a join is sent to the
    /// session service: a question the player leaves open uses none of it.
    ///
    /// Not on wasm: a wasm mod has no `[native]` section to declare it.
    ///
    /// Refused with `NotInMod` outside a mod's hook, `NotPermitted` without the package's declaration (also on
    /// a server and for an unidentified caller), `NotSignedIn` without a Microsoft account, `NotInWorld` with no
    /// world open, `InvalidInput`, `Declined` after the player said No, `Busy` and `RateLimited`. Only a join
    /// that was started is answered; an unanswered one is dropped with the world.
    #[access(ClientSetup)]
    fn session_join(
        &mut self,
        input: &str,
        token: u64,
    ) -> Result<SessionJoinTicket, SessionJoinRefusal>;
}
