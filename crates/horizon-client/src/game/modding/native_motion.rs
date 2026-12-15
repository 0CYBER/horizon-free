//! The player's motion for mods (docs/modding/src/how-to/native-mods.md, "A player's motion"): a push for the local player, on a
//! client, and retained collision-flag / supporting-block reads.
use super::Game;
use super::native_server::PlayerRead;
use horizon_core::geometry::Vec3;
use mod_api::{PlayerCollisionFlags, PlayerRef};

/// Each component of a push is clamped to this, in blocks a tick.
const PUSH_MAX: f32 = 4.0;
/// The velocity after a push: `kick` added, each component clamped; none when one of `kick`'s isn't a number.
fn pushed(velocity: [f64; 3], kick: [f32; 3]) -> Option<[f64; 3]> {
    if !kick.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(std::array::from_fn(|i| {
        velocity[i] + f64::from(kick[i].clamp(-PUSH_MAX, PUSH_MAX))
    }))
}

/// Validates a direct velocity write: none when any component is non-finite.
fn finite_velocity(velocity: [f64; 3]) -> Option<[f64; 3]> {
    velocity.iter().all(|v| v.is_finite()).then_some(velocity)
}

#[allow(dead_code)]
impl Game<'_> {
    /// For a client mod: a push added to the local player's velocity, in blocks a tick, as an
    /// explosion's knockback is (the window's player moves itself, as vanilla's client does). Each component is
    /// clamped to -4..4; a spectator, or a value that is not a number, is left alone.
    pub(super) fn push_player(&mut self, kick: [f32; 3]) {
        if let Some(p) = self.player.as_mut()
            && !p.spectator
            && let Some([x, y, z]) = pushed([p.velocity.x, p.velocity.y, p.velocity.z], kick)
        {
            p.velocity = horizon_core::geometry::Vec3::new(x, y, z);
            if kick[1] > 0.0 {
                p.ground.on_ground = false;
            }
        }
    }

    /// For a client mod: sets the local player's velocity directly, in blocks a tick, without
    /// sending any network packet (typically called from `player_tick_pre`). Non-finite
    /// values, a spectator, or no local player leave velocity unchanged.
    pub(super) fn set_local_player_velocity(&mut self, velocity: [f64; 3]) {
        if let Some(p) = self.player.as_mut()
            && !p.spectator
            && let Some([x, y, z]) = finite_velocity(velocity)
        {
            p.velocity = horizon_core::geometry::Vec3::new(x, y, z);
        }
    }

    /// For a client mod: sets the local player's on-ground flag directly without sending any
    /// network packet (typically called from `player_tick_pre`). A spectator or no local
    /// player is left alone.
    pub(super) fn set_local_player_on_ground(&mut self, on_ground: bool) {
        if let Some(p) = self.player.as_mut()
            && !p.spectator
        {
            p.ground.on_ground = on_ground;
        }
    }

    /// The four collision flags `Entity.move` left on a player's body, copied without rescanning
    /// collisions. Covers the local player's client prediction and a server-owned body
    /// (integrated-server host or fake player) that ran the local move path; connected server
    /// guests return `None`, including during their turn.
    pub(super) fn player_collision_flags(&self, player: PlayerRef) -> Option<PlayerCollisionFlags> {
        let body = match self.player_read_both(player)? {
            PlayerRead::Acting { body, .. } => {
                // Connected server guests swap into `self.player` during their turn, but their
                // packet moves only commit position and ground state, not all four collision flags.
                if self.is_logical_server()
                    && (self.lan_acting.is_some() || self.lan_acting_uuid.is_some())
                    && !self.lan_acting_fake
                {
                    return None;
                }
                body?
            }
            PlayerRead::Guest(guest) => {
                if !guest.is_fake() {
                    return None;
                }
                guest.motion.as_deref()?
            }
        };
        let c = body.collision;
        Some(PlayerCollisionFlags::new(
            c.horizontal,
            c.vertical,
            c.below,
            c.minor,
        ))
    }

    /// `Entity.mainSupportingBlockPos` retained from the player's last move, without rescanning
    /// collisions. `Some(None)` when the player is live with no retained supporting block; `None`
    /// for a stale or unavailable player, or a non-local player on a client.
    pub(super) fn player_supporting_block(&self, player: PlayerRef) -> Option<Option<[i32; 3]>> {
        let support = match self.player_read_both(player)? {
            PlayerRead::Acting { body, .. } => {
                if !self.is_logical_server() && body.is_none() {
                    return None;
                }
                body.and_then(|p| p.ground.supporting_block)
            }
            PlayerRead::Guest(guest) => guest
                .motion
                .as_deref()
                .and_then(|p| p.ground.supporting_block),
        };
        Some(support.map(|b| [b.x, b.y, b.z]))
    }

    /// `Entity.getOnPos()`: the player's retained supporting block when present, otherwise the
    /// feet block offset downward by `1.0E-5F`, without rescanning collisions. On a server, uses
    /// retained guest support if present and the guest's authoritative position for the feet
    /// fallback even before any guest motion is stored. On a client, uses local prediction.
    pub(super) fn player_on_block(&self, player: PlayerRef) -> Option<[i32; 3]> {
        let (support, position) = match self.player_read_both(player)? {
            PlayerRead::Acting { body, .. } => {
                let position = match body {
                    Some(p) => p.position,
                    None if self.is_logical_server() => {
                        let g = self.command_guest(self.lan_acting?)?;
                        Vec3::new(g.position[0], g.position[1], g.position[2])
                    }
                    None => return None,
                };
                (body.and_then(|p| p.ground.supporting_block), position)
            }
            PlayerRead::Guest(guest) => (
                guest
                    .motion
                    .as_deref()
                    .and_then(|p| p.ground.supporting_block),
                Vec3::new(guest.position[0], guest.position[1], guest.position[2]),
            ),
        };
        Some(super::native_entity_motion::on_block_position(
            support, position,
        ))
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn a_push_adds_to_the_velocity_clamped() {
        assert_eq!(
            pushed([0.1, -0.08, 0.0], [0.8, 0.55, -0.5]),
            Some([0.1 + 0.8f32 as f64, -0.08 + 0.55f32 as f64, -0.5])
        );
        assert_eq!(pushed([0.0; 3], [9.0, -9.0, 0.0]), Some([4.0, -4.0, 0.0]));
        assert_eq!(pushed([1.0; 3], [f32::NAN, 0.0, 0.0]), None);
        assert_eq!(pushed([1.0; 3], [0.0, f32::INFINITY, 0.0]), None);
    }

    #[test]
    fn local_player_velocity_rejects_non_finite_components() {
        assert_eq!(
            finite_velocity([0.25, 0.42, -0.5]),
            Some([0.25, 0.42, -0.5])
        );
        assert_eq!(finite_velocity([f64::NAN, 0.0, 0.0]), None);
        assert_eq!(finite_velocity([0.0, f64::INFINITY, 0.0]), None);
        assert_eq!(finite_velocity([0.0, 0.0, f64::NEG_INFINITY]), None);
    }

    #[test]
    fn local_player_velocity_and_on_ground_update_player_and_ignore_spectator() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
            )
            .unwrap(),
        );

        <dyn mod_api::ClientHost>::set_local_player_velocity(&mut game, [0.3, 0.42, -0.15]);
        <dyn mod_api::ClientHost>::set_local_player_on_ground(&mut game, false);
        let p = game.player.as_ref().unwrap();
        assert_eq!(
            [p.velocity.x, p.velocity.y, p.velocity.z],
            [0.3, 0.42, -0.15]
        );
        assert!(!p.ground.on_ground);

        // Non-finite velocity is ignored without disturbing existing velocity.
        <dyn mod_api::ClientHost>::set_local_player_velocity(&mut game, [f64::NAN, 1.0, 0.0]);
        let p = game.player.as_ref().unwrap();
        assert_eq!(
            [p.velocity.x, p.velocity.y, p.velocity.z],
            [0.3, 0.42, -0.15]
        );

        // Spectators are left alone by both setters.
        game.player.as_mut().unwrap().spectator = true;
        <dyn mod_api::ClientHost>::set_local_player_velocity(&mut game, [1.0, 2.0, 3.0]);
        <dyn mod_api::ClientHost>::set_local_player_on_ground(&mut game, true);
        let p = game.player.as_ref().unwrap();
        assert_eq!(
            [p.velocity.x, p.velocity.y, p.velocity.z],
            [0.3, 0.42, -0.15]
        );
        assert!(!p.ground.on_ground);
    }

    #[test]
    fn player_on_block_matches_vanilla_boundary_fallback() {
        use super::super::native_entity_motion::on_block_position;
        use horizon_core::position::BlockPos;

        // Retained support wins over the feet column.
        assert_eq!(
            on_block_position(Some(BlockPos::new(1, 64, -1)), Vec3::new(0.9, 65.0, -0.2)),
            [1, 64, -1]
        );
        // Airborne / no support: feet offset downward by 1.0E-5F (Entity.getOnPos).
        assert_eq!(
            on_block_position(None, Vec3::new(0.5, 65.0, 0.5)),
            [0, 64, 0]
        );
        assert_eq!(
            on_block_position(None, Vec3::new(0.5, 65.0 + 5.0e-6, 0.5)),
            [0, 64, 0]
        );
        assert_eq!(
            on_block_position(None, Vec3::new(0.5, 65.0 + 2.0e-5, 0.5)),
            [0, 65, 0]
        );
        assert_eq!(
            on_block_position(None, Vec3::new(-0.1, 0.0, -1.2)),
            [-1, -1, -2]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn player_collision_flags_and_support_reads_on_server_and_guests() {
        use super::super::native_guest_turn_tests::with_guests;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::position::BlockPos;
        use horizon_world::entity_move::CollisionFlags;
        use mod_api::{EntityRef, WorldEpoch};

        with_guests(|game| {
            let _serving = crate::game::integrated::tests::install_serving(game, false);
            super::super::native_guest_turn_tests::place_host(game);
            // Integrated-server host player: retained collision flags and support are copied
            // directly without rescanning world blocks.
            let host_uuid = horizon_client::lan::playerdata::ints_uuid(
                game.level.player_uuid.expect("host uuid"),
            );
            let host_player = game.player(host_uuid).expect("host player handle");
            {
                let body = game.player.as_mut().expect("host body");
                body.position = Vec3::new(0.9, 65.0, -0.2);
                body.collision = CollisionFlags {
                    horizontal: true,
                    vertical: true,
                    below: true,
                    minor: false,
                };
                body.ground.supporting_block = Some(BlockPos::new(1, 64, -1));
            }
            assert_eq!(
                host_player.collision_flags(game),
                Some(PlayerCollisionFlags::new(true, true, true, false))
            );
            assert_eq!(host_player.supporting_block(game), Some(Some([1, 64, -1])));
            assert_eq!(host_player.on_block(game), Some([1, 64, -1]));
            assert_eq!(host_player.entity().on_block(game), Some([1, 64, -1]));

            // Airborne host player: supporting_block is Some(None); on_block uses the 1.0E-5F
            // downward feet fallback at block boundaries.
            {
                let body = game.player.as_mut().expect("host body");
                body.ground.supporting_block = None;
                body.position = Vec3::new(0.5, 65.0, 0.5);
            }
            assert_eq!(host_player.supporting_block(game), Some(None));
            assert_eq!(host_player.on_block(game), Some([0, 64, 0]));
            game.player.as_mut().unwrap().position = Vec3::new(0.5, 65.0 + 2.0e-5, 0.5);
            assert_eq!(host_player.on_block(game), Some([0, 65, 0]));

            // Connected server guest before any guest motion is stored: collision_flags is None,
            // supporting_block is Some(None), and on_block uses authoritative guest position.
            let guest_a = game.player(12).expect("guest 12");
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(12, |g| {
                    g.motion = None;
                    g.position = [3.2, 70.0, -4.8];
                });
            assert_eq!(guest_a.collision_flags(game), None);
            assert_eq!(guest_a.supporting_block(game), Some(None));
            assert_eq!(guest_a.on_block(game), Some([3, 69, -5]));
            assert_eq!(guest_a.entity().on_block(game), Some([3, 69, -5]));

            // Connected server guest with retained motion & support: collision_flags stays None
            // both outside and during the guest's turn, while support/on_block read retained state.
            let mut guest_motion =
                PlayerMotion::new(game.motion, Vec3::new(3.2, 70.0, -4.8)).unwrap();
            guest_motion.collision = CollisionFlags {
                horizontal: true,
                vertical: false,
                below: false,
                minor: true,
            };
            guest_motion.ground.supporting_block = Some(BlockPos::new(4, 69, -5));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(12, |g| {
                    g.motion = Some(Box::new(guest_motion));
                });
            assert_eq!(guest_a.collision_flags(game), None);
            assert_eq!(guest_a.supporting_block(game), Some(Some([4, 69, -5])));
            assert_eq!(guest_a.on_block(game), Some([4, 69, -5]));
            assert_eq!(guest_a.entity().on_block(game), Some([4, 69, -5]));

            // During the connected guest's turn, collision_flags still answers None.
            let mut ran_turn = false;
            assert!(game.native_as_player_handle(guest_a, |game| {
                ran_turn = true;
                assert_eq!(guest_a.collision_flags(game), None);
                assert_eq!(guest_a.supporting_block(game), Some(Some([4, 69, -5])));
                assert_eq!(guest_a.on_block(game), Some([4, 69, -5]));
                assert_eq!(guest_a.entity().on_block(game), Some([4, 69, -5]));
            }));
            assert!(ran_turn);

            // Clearing retained support and applying a position-only guest update falls back to
            // the guest's authoritative position.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(12, |g| {
                    g.motion.as_mut().unwrap().ground.supporting_block = None;
                    g.position = [-1.4, 80.5, 2.1];
                });
            assert_eq!(guest_a.supporting_block(game), Some(None));
            assert_eq!(guest_a.on_block(game), Some([-2, 80, 2]));
            assert_eq!(guest_a.entity().on_block(game), Some([-2, 80, 2]));

            // Server-owned fake player body exposes retained collision flags and support.
            game.next_entity = 100;
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 1234, "bot").unwrap();
            let mut fake_motion =
                PlayerMotion::new(game.motion, Vec3::new(0.5, 65.0, 0.5)).unwrap();
            fake_motion.collision = CollisionFlags {
                horizontal: false,
                vertical: true,
                below: true,
                minor: false,
            };
            fake_motion.ground.supporting_block = Some(BlockPos::new(0, 64, 0));
            let guests = &mut game.lan.as_mut().unwrap().hub.guests;
            let fake_idx = guests
                .identity_index(fake.uuid(), fake.entity().id())
                .expect("fake guest index");
            guests.update(fake_idx, |g| {
                g.motion = Some(Box::new(fake_motion));
            });
            assert_eq!(
                fake.collision_flags(game),
                Some(PlayerCollisionFlags::new(false, true, true, false))
            );
            assert_eq!(fake.supporting_block(game), Some(Some([0, 64, 0])));
            assert_eq!(fake.on_block(game), Some([0, 64, 0]));

            // Stale handle returns None for all three reads.
            let entity = host_player.entity();
            let stale = mod_api::__private::game::player_ref(
                EntityRef::new(WorldEpoch::new(entity.epoch().get() + 1), entity.id()),
                host_player.uuid(),
            );
            assert_eq!(stale.collision_flags(game), None);
            assert_eq!(stale.supporting_block(game), None);
            assert_eq!(stale.on_block(game), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_collision_flags_and_support_reads_on_client() {
        use super::super::native_client_session::tests::logged_client;
        use super::super::native_entity_refs::tests::with_client_game;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::position::BlockPos;
        use horizon_world::entity_move::CollisionFlags;

        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let local = game.local_player().expect("local client player");
            {
                let body = game.player.as_mut().expect("local player body");
                body.position = Vec3::new(2.9, 64.5, 1.1);
                body.collision = CollisionFlags {
                    horizontal: true,
                    vertical: false,
                    below: false,
                    minor: true,
                };
                body.ground.supporting_block = Some(BlockPos::new(3, 64, 1));
            }
            assert_eq!(
                local.collision_flags(game),
                Some(PlayerCollisionFlags::new(true, false, false, true))
            );
            assert_eq!(local.supporting_block(game), Some(Some([3, 64, 1])));
            assert_eq!(local.on_block(game), Some([3, 64, 1]));

            // Airborne local player falls back to feet offset by 1.0E-5F.
            {
                let body = game.player.as_mut().unwrap();
                body.ground.supporting_block = None;
                body.position = Vec3::new(2.1, 65.0, 1.1);
            }
            assert_eq!(local.supporting_block(game), Some(None));
            assert_eq!(local.on_block(game), Some([2, 64, 1]));

            // Non-local player handle on client returns None.
            let other = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(local.entity().epoch(), local.entity().id() + 1),
                local.uuid() + 1,
            );
            assert_eq!(other.collision_flags(game), None);
            assert_eq!(other.supporting_block(game), None);
            assert_eq!(other.on_block(game), None);

            // Missing local player body returns None.
            game.player = None;
            assert_eq!(local.collision_flags(game), None);
            assert_eq!(local.supporting_block(game), None);
            assert_eq!(local.on_block(game), None);
        });
    }
}
