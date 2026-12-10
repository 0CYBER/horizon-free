//! A dedicated server's ban lists as mods read and write them (`banned-players.json`,
//! `banned-ips.json`), and the refusal a listed player meets at login.

/// One `banned-players.json` entry (`UserBanListEntry`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct BanEntry {
    /// The banned player's UUID.
    pub uuid: u128,
    /// Their name as the entry spells it.
    pub name: String,
    /// When the ban was made, milliseconds since the Unix epoch.
    pub created: i64,
    /// Who made it: a player's name, `Server` for the console, or a mod's id.
    pub source: String,
    /// When it ends, milliseconds since the Unix epoch; None for a ban that doesn't end.
    pub expires: Option<i64>,
    /// The reason; None reads as vanilla's default (`multiplayer.disconnect.banned.reason.default`).
    pub reason: Option<String>,
}

impl BanEntry {
    /// An entry from its fields.
    pub fn new(
        uuid: u128,
        name: String,
        created: i64,
        source: String,
        expires: Option<i64>,
        reason: Option<String>,
    ) -> Self {
        Self {
            uuid,
            name,
            created,
            source,
            expires,
            reason,
        }
    }
}

/// One `banned-ips.json` entry (`IpBanListEntry`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct IpBanEntry {
    /// The banned address as the entry spells it (`203.0.113.9`).
    pub address: String,
    /// When the ban was made, milliseconds since the Unix epoch.
    pub created: i64,
    /// Who made it: a player's name, `Server` for the console, or a mod's id.
    pub source: String,
    /// When it ends, milliseconds since the Unix epoch; None for a ban that doesn't end.
    pub expires: Option<i64>,
    /// The reason; None reads as vanilla's default.
    pub reason: Option<String>,
}

impl IpBanEntry {
    /// An entry from its fields.
    pub fn new(
        address: String,
        created: i64,
        source: String,
        expires: Option<i64>,
        reason: Option<String>,
    ) -> Self {
        Self {
            address,
            created,
            source,
            expires,
            reason,
        }
    }
}

/// The ban that refused a login (`player_login_refused`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum LoginBan {
    /// The player's own entry in `banned-players.json`.
    Player(BanEntry),
    /// The entry of the address they connect from in `banned-ips.json`.
    Ip(IpBanEntry),
}

/// Why `ban_player` or `ban_ip` banned nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BanRefusal {
    /// Not a dedicated server: only a dedicated server keeps ban lists.
    NotDedicated,
    /// Already banned: the first ban stands (vanilla's `commands.ban.failed`). Unban first to
    /// replace it.
    AlreadyBanned,
    /// `until` is not in the future.
    Expired,
    /// The address is not an IP address (`commands.banip.invalid`).
    InvalidAddress,
    /// `until` is more than `player_ban_until` allows ahead (`i64::MAX / 2` milliseconds).
    TooLong,
    /// The list file (`banned-players.json` or `banned-ips.json`) could not be written, so the ban
    /// would not survive a restart: it is not kept, and nobody is disconnected. The server logs why.
    /// The list is then saved again as it was; only when that fails too (the disk failing twice in a
    /// row) can the next start still find the refused ban, and the server logs that as an error.
    NotSaved,
}
