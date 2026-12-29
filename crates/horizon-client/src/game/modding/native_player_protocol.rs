//! The Minecraft release a player's client is on, for `PlayerRef::protocol_version`.
use super::Game;
use mod_api::PlayerRef;

impl Game<'_> {
    /// The protocol number of the release the player's client is on, this build's for an acting
    /// player with no known connection (the one running the server). None for a stale or
    /// unavailable player and an actor with no client.
    pub(super) fn player_protocol_version(&self, player: PlayerRef) -> Option<i32> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.sender.client_protocol());
        }
        (self.native_acting_player() == Some(player)
            && !self.lan_acting_fake
            && self.virtual_operator_record(player).is_none())
        .then_some(horizon_protocol::PROTOCOL_VERSION)
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_protocol::adapter::ServerVersion;

    /// Each player has their own client's number; a stale handle and a fake player have none.
    #[test]
    #[ignore = "daily"]
    fn a_player_has_the_protocol_version_of_their_client() {
        with_guests(|game| {
            let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(13, |g| {
                    g.sender.older_client = Some(ServerVersion::V1_21_4);
                });
            assert_eq!(a.protocol_version(game), Some(779));
            assert_eq!(b.protocol_version(game), Some(769));
            let gone = mod_api::__private::game::player_ref(a.entity(), 999);
            assert_eq!(gone.protocol_version(game), None);
            game.next_entity = 100;
            let level = game.level(game.dim.id()).unwrap();
            let machine = game.fake_player(level, 1234, "machine").unwrap();
            assert_eq!(machine.protocol_version(game), None);
        });
    }
}
