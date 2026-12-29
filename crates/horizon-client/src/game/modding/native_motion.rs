//! The player's motion for mods (docs/modding/src/how-to/native-mods.md, "A player's motion"): a push for the local player, on a
//! client, and retained collision-flag / supporting-block reads.
use super::Game;
use super::native_server::PlayerRead;
use horizon_core::geometry::Vec3;
use mod_api::{PlayerCollisionFlags, PlayerRef};

/// Each component of a push is clamped to this, in blocks a tick.
const PUSH_MAX: f32 = 4.0;
/// Each component of a `move_local_player_by` displacement must stay within `[-64.0, 64.0]`
/// (inclusive), matching `move_gate`'s per-move bound so collision scans remain bounded.
const MOVE_BY_MAX: f64 = 64.0;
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

/// Validates a `move_local_player_by` displacement: every axis must be finite and within
/// `[-MOVE_BY_MAX, MOVE_BY_MAX]` (inclusive).
fn valid_move_delta(delta: [f64; 3]) -> Option<horizon_core::geometry::Vec3> {
    delta
        .iter()
        .all(|v| v.is_finite() && v.abs() <= MOVE_BY_MAX)
        .then_some(horizon_core::geometry::Vec3::new(
            delta[0], delta[1], delta[2],
        ))
}

/// `ServerGamePacketListenerImpl.clampHorizontal` / `clampVertical`: what the server accepts
/// of a reported position.
const POSITION_HORIZONTAL_MAX: f64 = 3.0e7;
const POSITION_VERTICAL_MAX: f64 = 2.0e7;
/// The farthest `set_local_player_position` moves the player in one call, in blocks.
const SET_POSITION_MAX_DISTANCE: f64 = 128.0;

/// Validates a `set_local_player_position` target against where the player is: finite, inside
/// the server's accepted range and within `SET_POSITION_MAX_DISTANCE` of `from`.
fn valid_set_position(from: Vec3, position: [f64; 3]) -> Option<Vec3> {
    let [x, y, z] = position;
    if !position.iter().all(|v| v.is_finite())
        || x.abs() > POSITION_HORIZONTAL_MAX
        || z.abs() > POSITION_HORIZONTAL_MAX
        || y.abs() > POSITION_VERTICAL_MAX
    {
        return None;
    }
    let to = Vec3::new(x, y, z);
    let d = to.subtract(from);
    (d.x * d.x + d.y * d.y + d.z * d.z <= SET_POSITION_MAX_DISTANCE * SET_POSITION_MAX_DISTANCE)
        .then_some(to)
}

#[allow(dead_code)]
impl Game<'_> {
    /// For a client mod: puts the local player's feet at `position` on this client (see
    /// `ClientHost::set_local_player_position`). The old position follows, so nothing is
    /// interpolated, and the entity sections are told as a server teleport tells them. The
    /// position report is not sent here: the next tick's `PositionSender` update sees the
    /// move, and `request_position` makes it go out even when it is smaller than its
    /// threshold. Returns whether the player moved.
    pub(super) fn set_local_player_position(&mut self, position: [f64; 3]) -> bool {
        if !self.local_player_can_move() {
            return false;
        }
        let Some(from) = self.player.as_ref().map(|p| p.position) else {
            return false;
        };
        let Some(to) = valid_set_position(from, position) else {
            return false;
        };
        let column = |v: f64| (v.floor() as i32) >> 4;
        if !self
            .world
            .chunks
            .contains_key(&(column(to.x), column(to.z)))
        {
            return false;
        }
        if let Some(p) = self.player.as_mut() {
            p.position = to;
            p.old_position = to;
            // The last move's contacts describe where the player was.
            p.collision = Default::default();
            p.ground.horizontal_collision = false;
        }
        self.previous_position = to;
        // Ground and its supporting block at the destination (a zero displacement refreshes
        // them as the server's own translation does), before anything is told of the move.
        let _ = self.with_displacement_motion(|motion| {
            motion.predict_player_displacement(horizon_core::geometry::Vec3::ZERO)
        });
        let id = super::wire_entity_id_to_u32(self.own_entity_id());
        self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        if let Some(remote) = self.remote.as_mut() {
            // Kept from the first move until the server hears of it.
            remote.local_position_base.get_or_insert(from);
            remote.position_sender.request_position();
        }
        true
    }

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

    /// Whether the local player can move itself right now: shares the player's own movement
    /// predicate (present, alive, not sleeping, not riding).
    pub(super) fn local_player_can_move(&self) -> bool {
        let Some(player) = self.player.as_ref() else {
            return false;
        };
        self.screen != super::Screen::Dead
            && player.health.health() > 0.0
            && self.sleeping.is_none()
            && self.riding.is_none()
    }

    /// For a client mod: moves the local player by `delta` through ordinary collision
    /// resolution (`Entity.move(MoverType.SELF, delta)`), keeping step height, ground,
    /// velocity, and movement-history effects (fall distance is updated when
    /// `applyEffectsFromBlocks` runs, as in vanilla 26.4). Returns the actual displacement
    /// made, or `Ok(None)` when no local player can move or `delta` is non-finite / out of
    /// bounds.
    pub(super) fn move_local_player_by(
        &mut self,
        delta: [f64; 3],
    ) -> Result<Option<[f64; 3]>, mod_api::LevelWriteError> {
        let Some(delta) = valid_move_delta(delta) else {
            return Ok(None);
        };
        if !self.local_player_can_move() {
            return Ok(None);
        }
        let entities = self.player_entity_collisions();
        self.with_local_player_section_observer(|game| {
            let Some(player) = game.player.as_mut() else {
                return Ok(None);
            };
            player.client_side = true;
            let moved = horizon_client::motion::MotionWorld {
                entities: &entities,
                player,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                tag_items: None,
                block_registries: None,
            }
            .move_local_by(delta);
            match moved {
                Ok(v) => Ok(Some([v.x, v.y, v.z])),
                Err(_) => Err(mod_api::LevelWriteError::Unavailable),
            }
        })
    }

    /// `PlayerRef::hold_up`: the hub counts the player as standing on something
    /// (`Hub::hold_up`), and what it has fallen so far is forgotten. False for a stale or
    /// unavailable player, and on a client.
    pub(super) fn player_hold_up(&mut self, player: PlayerRef) -> bool {
        use super::commands::Target;
        let conn = match self.native_entity_target(player.entity()) {
            Some(Target::Player) => self.lan_acting,
            Some(Target::Guest(conn)) => Some(conn),
            _ => return false,
        };
        // False only for a guest whose body the server hasn't made yet, which hasn't fallen.
        self.entity_reset_fall_distance(player.entity());
        // The server's own player has no moves to judge.
        conn.is_none_or(|conn| self.lan.as_mut().is_some_and(|host| host.hub.hold_up(conn)))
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
    fn set_position_target_must_be_finite_in_range_and_near() {
        let here = Vec3::new(10.0, 64.0, -5.0);
        assert_eq!(
            valid_set_position(here, [12.5, 70.0, -5.0]),
            Some(Vec3::new(12.5, 70.0, -5.0))
        );
        // 128 blocks away is the limit, inclusive.
        assert!(valid_set_position(here, [138.0, 64.0, -5.0]).is_some());
        assert_eq!(valid_set_position(here, [138.001, 64.0, -5.0]), None);
        for bad in [
            [f64::NAN, 64.0, 0.0],
            [0.0, f64::INFINITY, 0.0],
            [0.0, 64.0, f64::NEG_INFINITY],
        ] {
            assert_eq!(valid_set_position(here, bad), None, "{bad:?}");
        }
        // Beyond what the server accepts of a report, even from a player already out there.
        let far = Vec3::new(3.0e7, 64.0, 0.0);
        assert!(valid_set_position(far, [3.0e7, 64.0, 0.0]).is_some());
        assert_eq!(valid_set_position(far, [3.0e7 + 1.0, 64.0, 0.0]), None);
        let high = Vec3::new(0.0, 2.0e7, 0.0);
        assert_eq!(valid_set_position(high, [0.0, 2.0e7 + 1.0, 0.0]), None);
    }

    #[test]
    fn set_local_player_position_snaps_without_interpolation_and_keeps_velocity() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        let start = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, start).unwrap());
        game.previous_position = start;
        game.player.as_mut().unwrap().velocity = horizon_core::geometry::Vec3::new(0.1, 0.2, 0.3);
        let host = |g: &mut crate::game::Game<'_>, to: [f64; 3]| {
            <dyn mod_api::ClientHost>::set_local_player_position(g, to)
        };

        // Chunk (1, 0) is not loaded: refused, nothing changed.
        assert!(!host(&mut game, [20.5, 64.0, 0.5]));
        assert_eq!(game.player.as_ref().unwrap().position, start);

        game.world.chunks.insert(
            (1, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(1, 0)),
        );
        assert!(host(&mut game, [20.5, 70.0, 0.5]));
        let to = horizon_core::geometry::Vec3::new(20.5, 70.0, 0.5);
        let p = game.player.as_ref().unwrap();
        assert_eq!(
            (p.position, p.old_position, game.previous_position),
            (to, to, to)
        );
        assert_eq!((p.velocity.x, p.velocity.y, p.velocity.z), (0.1, 0.2, 0.3));

        // Not finite, or a hop past the distance limit: refused.
        assert!(!host(&mut game, [f64::NAN, 70.0, 0.5]));
        assert!(!host(&mut game, [20.5 + 129.0, 70.0, 0.5]));
        assert_eq!(game.player.as_ref().unwrap().position, to);

        // No local player: refused.
        game.player = None;
        assert!(!host(&mut game, [20.5, 70.0, 0.5]));
    }

    #[test]
    fn move_local_player_delta_checks_finite_inclusive_bounds() {
        assert_eq!(
            valid_move_delta([0.0, 0.0, 0.0]),
            Some(horizon_core::geometry::Vec3::ZERO)
        );
        assert_eq!(
            valid_move_delta([MOVE_BY_MAX, -MOVE_BY_MAX, MOVE_BY_MAX]),
            Some(horizon_core::geometry::Vec3::new(
                MOVE_BY_MAX,
                -MOVE_BY_MAX,
                MOVE_BY_MAX
            ))
        );
        assert_eq!(
            valid_move_delta([-MOVE_BY_MAX, MOVE_BY_MAX, -MOVE_BY_MAX]),
            Some(horizon_core::geometry::Vec3::new(
                -MOVE_BY_MAX,
                MOVE_BY_MAX,
                -MOVE_BY_MAX
            ))
        );
        let over = MOVE_BY_MAX + 1.0e-6;
        for bad in [
            [over, 0.0, 0.0],
            [-over, 0.0, 0.0],
            [0.0, over, 0.0],
            [0.0, -over, 0.0],
            [0.0, 0.0, over],
            [0.0, 0.0, -over],
            [f64::NAN, 0.0, 0.0],
            [0.0, f64::INFINITY, 0.0],
            [0.0, 0.0, f64::NEG_INFINITY],
        ] {
            assert_eq!(valid_move_delta(bad), None, "expected refusal for {bad:?}");
        }
    }

    #[test]
    fn move_local_player_by_handles_wall_step_ground_fall_and_refusals() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let slab = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone_slab")
            .unwrap();
        // Flat stone floor at y = 63 across x = 0..12, z = 0..4.
        for x in 0..12 {
            for z in 0..4 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        // Bottom slab at (4, 64, 1) to test step-up (0.5 block <= 0.6 default step height).
        game.world.set(4, 64, 1, slab).unwrap();
        // Solid wall at x = 6, y = 64..66 to test horizontal collision.
        for z in 0..4 {
            game.world.set(6, 64, z, stone).unwrap();
            game.world.set(6, 65, z, stone).unwrap();
        }

        // No player -> Ok(None).
        game.player = None;
        assert_eq!(
            <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [1.0, 0.0, 0.0]),
            Ok(None)
        );

        let mut player = horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(2.5, 64.0, 1.5),
        )
        .unwrap();
        player.ground.on_ground = true;
        player.velocity = horizon_core::geometry::Vec3::new(0.5, 0.0, 0.0);
        game.player = Some(player);

        // Non-finite and out-of-bounds deltas return Ok(None) without moving.
        for bad in [[f64::NAN, 0.0, 0.0], [65.0, 0.0, 0.0], [0.0, -65.0, 0.0]] {
            assert_eq!(
                <dyn mod_api::ClientHost>::move_local_player_by(&mut game, bad),
                Ok(None)
            );
            assert_eq!(game.player.as_ref().unwrap().position.x, 2.5);
        }

        // Dead, sleeping, or riding player returns Ok(None) without moving.
        game.screen = super::super::Screen::Dead;
        assert_eq!(
            <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [1.0, 0.0, 0.0]),
            Ok(None)
        );
        game.screen = super::super::Screen::Playing;
        game.sleeping = Some([2, 64, 1]);
        assert_eq!(
            <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [1.0, 0.0, 0.0]),
            Ok(None)
        );
        game.sleeping = None;
        game.riding = Some(99);
        assert_eq!(
            <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [1.0, 0.0, 0.0]),
            Ok(None)
        );
        game.riding = None;

        // Step up onto the bottom slab at x = 4 (from x = 2.5 to x = 4.5, y: 64.0 -> 64.5).
        let stepped = <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [2.0, 0.0, 0.0])
            .unwrap()
            .expect("step move should succeed");
        assert!((stepped[0] - 2.0).abs() < 1e-6, "stepped={stepped:?}");
        assert!((stepped[1] - 0.5).abs() < 1e-6, "stepped={stepped:?}");
        let p = game.player.as_ref().unwrap();
        assert!((p.position.y - 64.5).abs() < 1e-6);

        // Move into the stone wall at x = 6: player width is 0.6 (half-width 0.3), so x stops at 5.7.
        game.player.as_mut().unwrap().velocity = horizon_core::geometry::Vec3::new(0.4, 0.0, 0.0);
        let hit_wall = <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [3.0, 0.0, 0.0])
            .unwrap()
            .expect("wall move should succeed");
        let p = game.player.as_ref().unwrap();
        assert!((p.position.x - 5.7).abs() < 1e-6, "pos={:?}", p.position);
        assert!((hit_wall[0] - 1.2).abs() < 1e-6, "hit_wall={hit_wall:?}");
        assert!(p.collision.horizontal);
        assert_eq!(p.velocity.x, 0.0, "horizontal collision zeroes velocity.x");

        // Fall and land on the stone floor: `Entity.move` updates `on_ground`, zeros
        // `velocity.y`, and records movement history; since 26.4 fall distance accumulates
        // and resets when `applyEffectsFromBlocks` flushes that history.
        let apply_block_effects = |game: &mut Game<'_>| {
            let entities = game.player_entity_collisions();
            let player = game.player.as_mut().unwrap();
            horizon_client::motion::MotionWorld {
                entities: &entities,
                player,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                tag_items: None,
                block_registries: None,
            }
            .apply_effects_from_blocks()
            .unwrap();
        };
        {
            let p = game.player.as_mut().unwrap();
            p.position = horizon_core::geometry::Vec3::new(1.5, 67.0, 1.5);
            p.ground.on_ground = false;
            p.fall_distance = 0.0;
            p.velocity = horizon_core::geometry::Vec3::new(0.0, -0.5, 0.0);
            p.history.clear();
        }
        let fell = <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [0.0, -1.5, 0.0])
            .unwrap()
            .expect("air fall should succeed");
        assert!((fell[1] + 1.5).abs() < 1e-6);
        let p = game.player.as_ref().unwrap();
        assert!(!p.ground.on_ground);
        assert_eq!(
            p.fall_distance, 0.0,
            "Entity.move defers fall_distance to applyEffectsFromBlocks in 26.4"
        );
        assert_eq!(p.history.records().len(), 1);
        apply_block_effects(&mut game);
        let p = game.player.as_ref().unwrap();
        assert!(p.fall_distance > 1.0, "fall_distance={}", p.fall_distance);

        let landed = <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [0.0, -2.5, 0.0])
            .unwrap()
            .expect("landing move should succeed");
        assert!((landed[1] + 1.5).abs() < 1e-6, "landed={landed:?}");
        let p = game.player.as_ref().unwrap();
        assert!((p.position.y - 64.0).abs() < 1e-6);
        assert!(p.ground.on_ground);
        assert_eq!(p.velocity.y, 0.0);
        apply_block_effects(&mut game);
        let p = game.player.as_ref().unwrap();
        assert_eq!(p.fall_distance, 0.0);

        // Outside the world phase -> LevelWriteError::Unavailable without unwinding.
        let outside = {
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
            <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [1.0, 0.0, 0.0])
        };
        assert_eq!(outside, Err(mod_api::LevelWriteError::Unavailable));
    }

    #[test]
    fn move_local_player_by_notifies_section_crossings_with_pre_update_ground_flag() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use mod_api::{EntityEnteringSectionEvent, Hooks, HostSide};
        use std::sync::{Arc, Mutex};

        type Seen = Arc<
            Mutex<
                Vec<(
                    [i32; 3],
                    [i32; 3],
                    Option<[f64; 3]>,
                    Option<bool>,
                    Option<[f64; 3]>,
                )>,
            >,
        >;
        struct SectionWatcher(Seen);
        #[mod_api::__subscriptions]
        impl Hooks for SectionWatcher {
            fn entity_entering_section(
                &self,
                host: HostSide<'_>,
                event: &mut EntityEnteringSectionEvent,
            ) {
                match &host {
                    HostSide::Client(h) => {
                        let _ = h.dimension();
                        assert!(event.entity.rotation(&**h).is_some());
                    }
                    HostSide::Server(h) => {
                        let _ = h.dimension();
                        assert!(event.entity.rotation(&**h).is_some());
                    }
                }
                let (pos, ground, vel) = match host {
                    HostSide::Client(h) => (
                        event.entity.position(&*h),
                        event.entity.on_ground(&*h),
                        event.entity.velocity(&*h),
                    ),
                    HostSide::Server(h) => (
                        event.entity.position(&*h),
                        event.entity.on_ground(&*h),
                        event.entity.velocity(&*h),
                    ),
                };
                self.0.lock().unwrap().push((
                    event.old_section,
                    event.new_section,
                    pos,
                    ground,
                    vel,
                ));
            }
        }

        let seen = Seen::default();
        let mods = vec![mod_api::ModEntry::new(
            "move-sections",
            Box::new(SectionWatcher(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let mut game = crate::game::native_machines::tests::server_game(&mut resources);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            // The movement and floor span the x=16 chunk boundary.
            game.world.chunks.insert(
                (1, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(1, 0)),
            );
            for x in 14..18 {
                game.world.set(x, 63, 1, stone).unwrap();
            }
            let mut player = horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(15.5, 65.0, 1.5),
            )
            .unwrap();
            player.ground.on_ground = false;
            player.velocity = horizon_core::geometry::Vec3::new(0.25, -0.5, 0.0);
            game.player = Some(player);
            // Listeners read the mover through the server's entity table.
            crate::game::native_entity_refs::tests::bind_local_player(&mut game, 7, 123);

            // Move out of section 0 into section 1 while landing on the stone floor at y = 64.
            let out = <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [1.0, -2.0, 0.0])
                .unwrap()
                .expect("out move");
            assert!((out[0] - 1.0).abs() < 1e-6);
            assert!((out[1] + 1.0).abs() < 1e-6);
            // Caller sees the updated on_ground flag after the move finishes.
            assert!(game.player.as_ref().unwrap().ground.on_ground);

            // Move back from section 1 into section 0.
            let back = <dyn mod_api::ClientHost>::move_local_player_by(&mut game, [-1.0, 0.0, 0.0])
                .unwrap()
                .expect("back move");
            assert!((back[0] + 1.0).abs() < 1e-6);

            let log = seen.lock().unwrap();
            assert_eq!(log.len(), 2, "expected two crossings, got {log:?}");
            assert_eq!(log[0].0, [0, 4, 0]);
            assert_eq!(log[0].1, [1, 4, 0]);
            assert_eq!(log[0].2, Some([16.5, 64.0, 1.5]));
            // Crossing listener observed the old ground flag at the position write.
            assert_eq!(log[0].3, Some(false));
            assert_eq!(log[0].4, Some([0.25, -0.5, 0.0]));

            assert_eq!(log[1].0, [1, 4, 0]);
            assert_eq!(log[1].1, [0, 4, 0]);
            assert_eq!(log[1].3, Some(true));
        });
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
