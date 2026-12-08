//! `Player#setCompassTarget` for native server mods: the position a compass points to for one
//! player, sent as the default spawn position (`ClientboundSetDefaultSpawnPositionPacket`).
use super::Game;
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::PlayerRef;

impl Game<'_> {
    /// Points `player`'s compasses at the block `pos` in the level they are in, until the world's
    /// spawn is sent to them again (a respawn, a change of level, `/setworldspawn`). Their
    /// recovery and lodestone compasses are not changed. False for a stale or offline player, a
    /// player outside the Overworld (Horizon's client keeps a spawn position only there, so the
    /// packet would be dropped) and a client.
    pub(super) fn player_set_compass_target(&mut self, player: PlayerRef, pos: [i32; 3]) -> bool {
        if self.remote.is_some() {
            return false;
        }
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let Some(dimension) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.online_players().find(|g| g.uuid == uuid))
            .map(|g| g.dimension.clone())
            .filter(|dimension| dimension == "minecraft:overworld")
        else {
            return false;
        };
        self.native_send(
            uuid,
            C::SetDefaultSpawnPosition(play::SetDefaultSpawnPosition {
                pos: play::GlobalPos { dimension, pos },
                yaw: 0.0,
                pitch: 0.0,
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_protocol::packets::play::Clientbound as C;

    /// The compass target goes to that player alone, in the level they are in, as the spawn
    /// position packet.
    #[test]
    #[ignore = "daily"]
    fn a_compass_target_is_sent_as_the_spawn_position_to_that_player() {
        with_guests(|game| {
            let a = game.player(12).unwrap();
            // The acting guest's packets are collected while it acts and flushed after.
            let sent: Vec<_> = game
                .as_guest(12, |game| {
                    assert!(game.player_set_compass_target(a, [5, 70, -9]));
                    game.guest_packets
                        .iter()
                        .filter_map(|packet| match packet {
                            C::SetDefaultSpawnPosition(p) => Some(p.pos.pos),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap();
            assert_eq!(sent, [[5, 70, -9]]);
        });
    }

    /// The client keeps a spawn position only in the Overworld, so a compass target for a player
    /// in another level is refused and nothing is sent.
    #[test]
    #[ignore = "daily"]
    fn a_compass_target_outside_the_overworld_is_refused() {
        with_guests(|game| {
            let a = game.player(12).unwrap();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.dimension = "minecraft:the_nether".to_owned());
            let sent: Vec<_> = game
                .as_guest(12, |game| {
                    assert!(!game.player_set_compass_target(a, [5, 70, -9]));
                    game.guest_packets
                        .iter()
                        .filter(|packet| matches!(packet, C::SetDefaultSpawnPosition(_)))
                        .count()
                })
                .into_iter()
                .collect();
            assert_eq!(sent, [0]);
        });
    }
}
