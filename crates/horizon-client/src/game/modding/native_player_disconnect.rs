//! `player_disconnect`: a server mod sends a player away with a reason, as `/kick` does.

use super::Game;
use horizon_client::{lan::data::component_nbt, text::Text};
use mod_api::PlayerRef;

impl Game<'_> {
    /// Kicks a network or fake player with `reason` through the shared leave path.
    /// The calling hook finishes before the next poll removes the player, broadcasts
    /// their leave and fires `player_logged_out`; `player_kicked` hears the reason.
    /// With regions on, a player held by another region is kicked on their owning
    /// region's next tick with the same reason.
    /// False for a stale or unavailable player, the single-player owner or a player
    /// already leaving: the first reason stands, and nothing more is sent or heard.
    pub(super) fn player_disconnect(&mut self, player: PlayerRef, reason: Text) -> bool {
        if let Some(conn) = self.disconnect_target(player) {
            return self.kick_conn(conn, component_nbt(&reason.component()));
        }
        if !self.far_disconnect_target(player) {
            return false;
        }
        let reason = component_nbt(&reason.component());
        self.forward_to_far_player(player.uuid(), move |owner| {
            if let Some(conn) = owner.disconnect_target(player) {
                owner.kick_conn(conn, reason);
            }
        })
    }

    /// Whether `player` is a disconnectable player held by another region.
    fn far_disconnect_target(&self, player: PlayerRef) -> bool {
        let Some(hub) = self.lan.as_ref().map(|host| &host.hub) else {
            return false;
        };
        hub.singleplayer_owner != Some(player.uuid()) && self.far_of(player).is_some()
    }

    /// The guest record of a network or fake player, including an acting or displaced one.
    fn disconnect_target(&self, player: PlayerRef) -> Option<u32> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        let hub = &self.lan.as_ref()?.hub;
        let guest = hub.guests.get(
            hub.guests
                .identity_index(player.uuid(), player.entity().id())?,
        )?;
        (guest.placed
            && (guest.participates_online() || guest.is_fake())
            && hub.singleplayer_owner != Some(player.uuid()))
        .then_some(guest.conn)
    }
}
