//! `player_ban_until`: a server mod bans with the dedicated server's own ban list. The entry has
//! `expires` set, so the login check, `/banlist` and vanilla's `/pardon` treat it as they treat any
//! ban, and it survives a restart.
//!
//! `ban_player`, `ban_ip`, their unbans and the list reads work on `banned-players.json` and
//! `banned-ips.json` as the console's `/ban`, `/ban-ip`, `/pardon`, `/pardon-ip` and `/banlist` do.

use super::{Game, dedicated};
use horizon_protocol::text::translatable;
use horizon_server_files::duration::{MAX_DURATION, duration_text, now_millis};
use horizon_server_files::user_lists::{self, BanEntry, BanList, NameAndId, format_date};
use mod_api::{BanRefusal, PlayerRef};

/// Who a mod's ban is by: the mod's id.
fn by() -> &'static str {
    mod_api::content::crash::current_native_mod().unwrap_or("Server")
}

/// Puts a ban ending `millis` after `now` on the list, which saves it; `None` when the player is
/// already banned (as vanilla's `/ban`, it never replaces a ban). A ban that has ended is no ban.
fn add_ban(
    bans: &mut BanList,
    user: NameAndId,
    by: &str,
    now: i64,
    millis: i64,
    reason: Option<String>,
) -> Option<BanEntry<NameAndId>> {
    if bans.get(&user).is_some() {
        return None;
    }
    let mut ban = BanEntry::new(user, Some(by.to_owned()), Some(now + millis), reason);
    ban.created = now;
    bans.add(ban.clone());
    Some(ban)
}

impl Game<'_> {
    /// The real player behind a handle that is still theirs.
    fn moderation_target(&self, player: PlayerRef) -> Option<NameAndId> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        let hub = &self.lan.as_ref()?.hub;
        let guest = hub.guests.get(
            hub.guests
                .identity_index(player.uuid(), player.entity().id())?,
        )?;
        (guest.placed && !guest.is_fake()).then(|| NameAndId {
            id: guest.uuid,
            name: guest.name.clone(),
        })
    }

    /// A temporary ban in `banned-players.json`, and the kick.
    pub(super) fn player_ban_until(&mut self, player: PlayerRef, until: i64, reason: &str) -> bool {
        let now = now_millis();
        if !(1..=MAX_DURATION).contains(&until.saturating_sub(now)) {
            return false;
        }
        let Some(until) = whole_second(until) else {
            return false;
        };
        let millis = until - now;
        let (Some(user), Some(lists)) = (self.moderation_target(player), self.server_lists.clone())
        else {
            return false;
        };
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let by = by();
        let reason = (!reason.is_empty()).then(|| reason.to_owned());
        let Some(ban) = add_ban(
            &mut lists.lock().unwrap().bans,
            user.clone(),
            by,
            now,
            millis,
            reason.clone(),
        ) else {
            return false;
        };
        let what = duration_text(millis);
        let why = reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        dedicated::log(
            "INFO",
            &format!("[tempban] {by} banned {} for {what}{why}", user.name),
        );
        let kick = dedicated::ban_message(&ban);
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| g.uuid == user.id)
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            host.hub.kick(conn, kick.clone());
        }
        dedicated::events::record(
            "ban",
            &user.name,
            user.id,
            serde_json::json!({
                "reason": reason,
                "by": by,
                "until": ban.expires.map(format_date),
            }),
        );
        true
    }
}

/// A player ban as the mod API reads it.
pub(super) fn api_ban(ban: &user_lists::BanEntry<NameAndId>) -> mod_api::BanEntry {
    mod_api::BanEntry::new(
        ban.user.id,
        ban.user.name.clone(),
        ban.created,
        ban.source.clone(),
        ban.expires,
        ban.reason.clone(),
    )
}

/// An address ban as the mod API reads it.
pub(super) fn api_ip_ban(ban: &user_lists::BanEntry<String>) -> mod_api::IpBanEntry {
    mod_api::IpBanEntry::new(
        ban.user.clone(),
        ban.created,
        ban.source.clone(),
        ban.expires,
        ban.reason.clone(),
    )
}

/// A ban's `source`: the one the mod gave, else the mod's id.
fn source(given: &str) -> String {
    if given.is_empty() {
        by().to_owned()
    } else {
        given.to_owned()
    }
}

/// `until` rounded up to a whole second: the ban lists keep whole seconds, so a ban never ends
/// before the time asked, also after a restart. None past `i64::MAX`'s last whole second.
fn whole_second(until: i64) -> Option<i64> {
    let second = until.div_euclid(1000).checked_mul(1000)?;
    if until.rem_euclid(1000) == 0 {
        Some(second)
    } else {
        second.checked_add(1000)
    }
}

/// A mod's ban end `until` (None: for good), rounded up to a whole second; refused when it is not
/// in the future or further ahead than `player_ban_until` allows.
fn ban_end(until: Option<i64>) -> Result<Option<i64>, BanRefusal> {
    let Some(until) = until else {
        return Ok(None);
    };
    let now = now_millis();
    if until <= now {
        return Err(BanRefusal::Expired);
    }
    if until.saturating_sub(now) > MAX_DURATION {
        return Err(BanRefusal::TooLong);
    }
    whole_second(until).map(Some).ok_or(BanRefusal::TooLong)
}

/// Whether a ban that hasn't ended is listed (`get` drops ended ones first).
fn has_ban<E: user_lists::Entry>(list: &mut user_lists::UserList<E>, user: &E::User) -> bool {
    list.get(user).is_some()
}

/// A mod's ban whose list file couldn't be written is refused (`NotSaved`): `try_add` took it back
/// out, so it is neither kept nor survives a restart, and nobody is disconnected.
fn not_saved(file: &std::path::Path, saved: std::io::Result<bool>) -> Result<(), BanRefusal> {
    saved.map(|_| ()).map_err(|e| {
        log::warn!(
            "Could not save {}: {e}; the mod's ban is not kept",
            file.display()
        );
        BanRefusal::NotSaved
    })
}

impl Game<'_> {
    /// `BanPlayerCommands.banPlayers` for one player, by a mod: the entry, then the kick.
    pub(super) fn ban_player(
        &mut self,
        uuid: u128,
        name: &str,
        reason: Option<&str>,
        source_name: &str,
        until: Option<i64>,
    ) -> Result<mod_api::BanEntry, BanRefusal> {
        let lists = self.server_lists.clone().ok_or(BanRefusal::NotDedicated)?;
        let until = ban_end(until)?;
        let user = NameAndId {
            id: uuid,
            name: name.to_owned(),
        };
        let ban = user_lists::BanEntry::new(
            user.clone(),
            Some(source(source_name)),
            until,
            reason.map(str::to_owned),
        );
        {
            let mut lists = lists.lock().unwrap();
            if has_ban(&mut lists.bans, &user) {
                return Err(BanRefusal::AlreadyBanned);
            }
            let saved = lists.bans.try_add(ban.clone());
            not_saved(&lists.bans.file, saved)?;
        }
        self.kick_uuid(uuid, translatable("multiplayer.disconnect.banned", &[]));
        Ok(api_ban(&ban))
    }

    /// `PardonCommand.pardonPlayers` for one player, by a mod.
    pub(super) fn unban_player(&mut self, uuid: u128) -> bool {
        let Some(lists) = &self.server_lists else {
            return false;
        };
        let mut lists = lists.lock().unwrap();
        // The list is keyed by UUID; the name plays no part in finding the entry.
        let user = NameAndId {
            id: uuid,
            name: String::new(),
        };
        // An ended ban is no ban: dropped as `ban_player` drops it, and not reported as removed.
        has_ban(&mut lists.bans, &user) && lists.bans.remove(&user)
    }

    /// `BanIpCommands.banIp`, by a mod: the entry, then every player on that address is kicked.
    pub(super) fn ban_ip(
        &mut self,
        address: &str,
        reason: Option<&str>,
        source_name: &str,
        until: Option<i64>,
    ) -> Result<Vec<u128>, BanRefusal> {
        let lists = self.server_lists.clone().ok_or(BanRefusal::NotDedicated)?;
        // One address has one entry, kept in its canonical spelling (`::ffff:192.0.2.1` is
        // `192.0.2.1`), however an existing entry or the caller spells it.
        let Ok(ip) = address
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.to_canonical())
        else {
            return Err(BanRefusal::InvalidAddress);
        };
        let until = ban_end(until)?;
        let address = ip.to_string();
        {
            let mut lists = lists.lock().unwrap();
            // Every spelling is asked: an ended entry in one must not hide a ban in another.
            if dedicated::ip_ban(&mut lists.ip_bans, ip).is_some() {
                return Err(BanRefusal::AlreadyBanned);
            }
            let entry = user_lists::BanEntry::new(
                address.clone(),
                Some(source(source_name)),
                until,
                reason.map(str::to_owned),
            );
            let saved = lists.ip_bans.try_add(entry);
            not_saved(&lists.ip_bans.file, saved)?;
        }
        let kicked = self.ip_ban_players(&address);
        for &uuid in &kicked {
            self.kick_uuid(uuid, translatable("multiplayer.disconnect.ip_banned", &[]));
        }
        Ok(kicked)
    }

    /// `PardonIpCommand.unban`, by a mod.
    pub(super) fn unban_ip(&mut self, address: &str) -> bool {
        let Some(lists) = &self.server_lists else {
            return false;
        };
        let Ok(ip) = address.parse::<std::net::IpAddr>() else {
            return false;
        };
        let mut lists = lists.lock().unwrap();
        // An ended ban is no ban, as in `unban_player`: dropped, and not reported as removed.
        let live = dedicated::ip_ban(&mut lists.ip_bans, ip.to_canonical()).is_some();
        let keys: Vec<String> = {
            let entries = lists.ip_bans.entries();
            dedicated::ip_ban_keys(entries.iter().map(|e| e.user.as_str()), ip)
                .map(str::to_owned)
                .collect()
        };
        // Every spelling goes, not only the first found.
        for key in &keys {
            lists.ip_bans.remove(key);
        }
        live
    }

    /// The player bans that haven't ended.
    pub(super) fn bans(&self) -> Vec<mod_api::BanEntry> {
        let Some(lists) = &self.server_lists else {
            return Vec::new();
        };
        let now = now_millis();
        let lists = lists.lock().unwrap();
        lists
            .bans
            .entries()
            .into_iter()
            .filter(|ban| ban.expires.is_none_or(|expires| expires > now))
            .map(api_ban)
            .collect()
    }

    /// The address bans that haven't ended.
    pub(super) fn ip_bans(&self) -> Vec<mod_api::IpBanEntry> {
        let Some(lists) = &self.server_lists else {
            return Vec::new();
        };
        let now = now_millis();
        let lists = lists.lock().unwrap();
        lists
            .ip_bans
            .entries()
            .into_iter()
            .filter(|ban| ban.expires.is_none_or(|expires| expires > now))
            .map(api_ip_ban)
            .collect()
    }

    /// The ban of one player, if it hasn't ended.
    pub(super) fn ban_entry(&self, uuid: u128) -> Option<mod_api::BanEntry> {
        let lists = self.server_lists.as_ref()?;
        let mut lists = lists.lock().unwrap();
        let user = NameAndId {
            id: uuid,
            name: String::new(),
        };
        lists.bans.get(&user).map(api_ban)
    }

    /// The ban of one address, as the login check finds it, if it hasn't ended.
    pub(super) fn ip_ban_entry(&self, address: &str) -> Option<mod_api::IpBanEntry> {
        let ip = address.parse::<std::net::IpAddr>().ok()?;
        let lists = self.server_lists.as_ref()?;
        let mut lists = lists.lock().unwrap();
        dedicated::ip_ban(&mut lists.ip_bans, ip).map(|ban| api_ip_ban(&ban))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: u128, name: &str) -> NameAndId {
        NameAndId {
            id,
            name: name.into(),
        }
    }

    #[test]
    fn a_ban_in_force_is_not_replaced_but_an_ended_one_is() {
        let file =
            std::env::temp_dir().join(format!("horizon-mod-ban-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut bans = BanList::new(&file);
        let now = now_millis();
        assert!(add_ban(&mut bans, user(1, "A"), "Op", now, 3_600_000, None).is_some());
        assert!(add_ban(&mut bans, user(1, "A"), "Op", now, 60_000, None).is_none());
        // Permanent ban: not replaced by a shorter one.
        assert!(bans.add(BanEntry::new(user(2, "B"), Some("Op".into()), None, None)));
        assert!(add_ban(&mut bans, user(2, "B"), "Op", now, 60_000, None).is_none());
        // An ended ban is dropped when asked about, so a new one can be made.
        assert!(bans.add(BanEntry::new(
            user(3, "C"),
            Some("Op".into()),
            Some(now - 1),
            None
        )));
        assert!(add_ban(&mut bans, user(3, "C"), "Op", now, 60_000, None).is_some());
        let _ = std::fs::remove_file(&file);
    }
}
