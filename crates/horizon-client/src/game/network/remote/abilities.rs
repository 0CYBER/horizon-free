//! The server's ClientboundPlayerAbilitiesPacket on the local player (`ClientPacketListener
//! .handlePlayerAbilities`).
use super::*;

/// `Abilities.walkingSpeed` before the server sends one.
const WALKING_SPEED: f32 = 0.1;

/// The walking speed `AbstractClientPlayer.getFieldOfViewModifier` divides the movement speed by:
/// the last abilities packet's (`Abilities.setWalkingSpeed`), else the default.
fn walking_speed(abilities: Option<&play::PlayerAbilities>) -> f32 {
    abilities.map_or(WALKING_SPEED, |a| a.walking_speed)
}

impl Game<'_> {
    /// ClientPacketListener.handlePlayerAbilities: the player flies, may fly
    /// and is invulnerable as the server says (bits 2, 4 and 1). The walking
    /// speed is read where the field of view needs it
    /// ([`Game::remote_walking_speed`]), the instabuild bit where the packet
    /// is handled (`Game::creative`).
    pub(super) fn apply_remote_abilities(&mut self) {
        let (Some(player), Some(a)) = (
            self.player.as_mut(),
            self.remote.as_ref().and_then(|r| r.abilities.as_ref()),
        ) else {
            return;
        };
        player.invulnerable = a.flags & 1 != 0;
        player.flying = a.flags & 2 != 0;
        player.may_fly = a.flags & 4 != 0;
        player.flying_speed = a.flying_speed;
    }

    /// `Abilities.getWalkingSpeed()` of the local player: the server's, on a server.
    pub(in crate::game) fn remote_walking_speed(&self) -> f32 {
        walking_speed(self.remote.as_ref().and_then(|r| r.abilities.as_ref()))
    }

    /// ClientPacketListener.handleRotatePlayer: the server's yaw and pitch, each added to the
    /// current one when its bit says relative, then sent back as a `Rot` move with both
    /// flags false.
    pub(super) fn remote_rotation(&mut self, p: &play::PlayerRotation) {
        self.yaw = if p.relative_yaw {
            self.yaw + p.yaw
        } else {
            p.yaw
        };
        self.pitch = (if p.relative_pitch {
            self.pitch + p.pitch
        } else {
            p.pitch
        })
        .clamp(-90.0, 90.0);
        self.snap_player_model_rotation();
        self.send(S::MovePlayerRot(play::MovePlayerRot {
            yaw: self.yaw,
            pitch: self.pitch,
            flags: 0,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::camera::{FovPlayer, field_of_view_modifier};

    fn fov(walking: f32, movement: f64) -> f32 {
        let player = FovPlayer {
            flying: false,
            walking_speed: walking,
            movement_speed: movement,
            using: None,
        };
        field_of_view_modifier(&player, true, 1.0)
    }

    #[test]
    fn the_field_of_view_divides_by_the_servers_walking_speed() {
        // A server that sets the walking speed to 0.2 and the movement speed to 0.2: vanilla's
        // getFieldOfViewModifier is (0.2 / 0.2 + 1) / 2 = 1. Kept at 0.1 it would be
        // (0.2 / 0.1 + 1) / 2 = 1.5, a zoomed-out view.
        let packet = play::PlayerAbilities {
            flags: 0,
            flying_speed: 0.05,
            walking_speed: 0.2,
        };
        assert_eq!(fov(walking_speed(Some(&packet)), 0.2), 1.0);
        // Before any packet: vanilla's default 0.1, a still player at the base speed 0.1.
        assert_eq!(walking_speed(None), 0.1);
        assert_eq!(fov(walking_speed(None), 0.1), 1.0);
    }

    /// `handleRotatePlayer` sets both rotations then `setOldRot` snaps both
    /// old ones (`absSnapRotationTo`): the own model's yaw and head pitch do
    /// not ease for a frame after a server rotation, relative or absolute.
    /// Head yaw is vanilla's exception: the packet never writes
    /// `yHeadRot`/`yHeadRotO`, so it keeps its old values and eases in the
    /// tick that follows (`Player.aiStep` sets `yHeadRot` there).
    #[test]
    #[ignore = "daily"]
    fn a_server_rotation_snaps_the_own_models_yaw_and_pitch() {
        use crate::game::native_entity_refs::tests::with_client_game;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        use horizon_protocol::packets::play::Clientbound as C;

        with_client_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.yaw = 10.0;
            game.pitch = 5.0;
            game.tick_player_model();
            let scramble = |game: &mut Game<'_>| {
                let m = game.player_model.as_mut().unwrap();
                m.yaw = 10.0;
                m.previous_yaw = 9.0;
                m.head_yaw = 10.0;
                m.previous_head_yaw = 9.0;
                m.head_pitch = 5.0;
                m.previous_head_pitch = 4.0;
            };
            let angles = |game: &Game<'_>| {
                let m = game.player_model.as_ref().unwrap();
                (
                    m.yaw,
                    m.previous_yaw,
                    m.head_yaw,
                    m.previous_head_yaw,
                    m.head_pitch,
                    m.previous_head_pitch,
                )
            };
            scramble(game);
            game.handle_packet(C::PlayerRotation(play::PlayerRotation {
                yaw: 170.0,
                relative_yaw: false,
                pitch: -40.0,
                relative_pitch: false,
            }))
            .unwrap();
            assert_eq!(
                angles(game),
                (170.0, 170.0, 10.0, 9.0, -40.0, -40.0),
                "absolute: old yaw and pitch are the new ones, no one-frame ease; \
                 head yaw is untouched and still carries its old values"
            );
            // The tick that lays the model's old rotations down from its
            // current ones keeps the snapped yaw, and only there does the
            // head yaw take the new yaw (from the head's own old value).
            game.tick_player_model();
            assert_eq!(angles(game).1, 170.0, "previous_yaw after the tick");
            assert_eq!(angles(game).2, 170.0, "head_yaw after the tick");
            assert_eq!(angles(game).3, 10.0, "previous_head_yaw after the tick");

            scramble(game);
            game.handle_packet(C::PlayerRotation(play::PlayerRotation {
                yaw: 30.0,
                relative_yaw: true,
                pitch: 10.0,
                relative_pitch: true,
            }))
            .unwrap();
            assert_eq!(
                angles(game),
                (200.0, 200.0, 10.0, 9.0, -30.0, -30.0),
                "relative: the deltas apply first, then both old rotations snap; \
                 head yaw again keeps its old values"
            );
        });
    }
}
