//! `player_ban_until`: a server mod bans with the dedicated server's own list
//! (`game/administration/tempban.rs`).

use super::{Game, tempban};
use horizon_server_files::duration::{MAX_DURATION, now_millis};
use horizon_server_files::user_lists::NameAndId;
use mod_api::PlayerRef;

/// Who a mod's ban is by: the mod's id.
fn by() -> &'static str {
    mod_api::content::crash::current_native_mod().unwrap_or("Server")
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

    /// A temporary ban in `banned-players.json`, as `/tempban`'s, and the kick.
    pub(super) fn player_ban_until(&mut self, player: PlayerRef, until: i64, reason: &str) -> bool {
        let now = now_millis();
        if !(1..=MAX_DURATION).contains(&until.saturating_sub(now)) {
            return false;
        }
        // `/tempban`'s entry rounds the end up to a whole second.
        let millis = until - now;
        let (Some(user), Some(lists)) = (self.moderation_target(player), self.server_lists.clone())
        else {
            return false;
        };
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        let reason = (!reason.is_empty()).then(|| reason.to_owned());
        tempban::ban_and_kick(&lists, &mut host.hub, user, by(), now, millis, reason).is_some()
    }
}
