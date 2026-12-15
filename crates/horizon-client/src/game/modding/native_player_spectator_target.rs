//! `PlayerRef::spectator_target`: the entity a spectating server player is watching through
//! (`ServerPlayer.getCamera`, which Paper reads as `Player#getSpectatorTarget`).
use super::Game;
use mod_api::{EntityRef, PlayerRef};

impl Game<'_> {
    /// The entity `player`'s view is on: the target a spectator's click or `/spectate` chose, kept
    /// until they sneak, leave spectator mode, are teleported or the entity is gone. Inner None
    /// when the player watches through their own eyes, and for a camera that is not an entity
    /// handle (a dragon part, primed TNT or falling block the game follows but mods are not given).
    /// The outer None is a stale or offline player, a fake player and a client.
    pub(super) fn player_spectator_target(&self, player: PlayerRef) -> Option<Option<EntityRef>> {
        if self.remote.is_some() || self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return None;
        }
        let guests = &self.lan.as_ref()?.hub.guests;
        let index = guests.identity_index(player.uuid(), player.entity().id())?;
        let guest = &guests[index];
        if !guest.participates_online() || guest.is_fake() {
            return None;
        }
        let conn = guest.conn;
        Some(
            self.cmds
                .guest_cameras
                .get(&conn)
                .map(|camera| super::wire_entity_id_to_u32(camera.id))
                .and_then(|id| self.entity(id)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;

    /// A guest's camera reads back as the entity handle it watches, and as no entity once the
    /// view is back on the player.
    #[test]
    #[ignore = "daily"]
    fn the_spectator_target_reads_the_camera_entity() {
        with_guests(|game| {
            let watcher = game.player(12).unwrap();
            let watched = game.player(13).unwrap();
            assert_eq!(game.player_spectator_target(watcher), Some(None));
            game.guest_set_camera(0, Some(13));
            assert_eq!(
                game.player_spectator_target(watcher),
                Some(Some(watched.entity()))
            );
            assert_eq!(game.player_spectator_target(watched), Some(None));
            game.guest_set_camera(0, None);
            assert_eq!(game.player_spectator_target(watcher), Some(None));
        });
    }
}
