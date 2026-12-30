//! Server-side player bots for mods (docs/native-mods.md, "Server hooks for plugin ports: player
//! bots"): a mod that drives a server player itself (a fake client sending its own moves) asks
//! where the player's movement code would take them in one tick, and which block shapes are in
//! a box. Nothing runs unless a mod calls it, and neither changes the player or the level.
use super::Game;
use horizon_client::collisions::SceneCollisions;
use horizon_client::motion::{MotionWorld, PlayerMotion};
use horizon_client::sprint::Keys;
use horizon_core::geometry::{Aabb, Vec3, VoxelShape};
use horizon_core::position::{BlockPos, ChunkPos};
use horizon_world::block_collision_scan::{
    BlockCollisionScan, BlockCollisionWorld, CollisionBlock,
};
use horizon_world::collision_context::CollisionContext;
use mod_api::__private::game::Fields;
use mod_api::{PlayerInput, SimulatedMove};
use std::io;
use std::ops::ControlFlow;

#[path = "native_bots/no_collision.rs"]
mod no_collision;
#[cfg(test)]
#[path = "native_bots/presence_tests.rs"]
mod presence_tests;

/// The most block cells `native_collision_boxes` looks at: a box of about 100 blocks a side.
const COLLISION_CELLS: usize = 1_000_000;

/// The keys a bot's input presses: the direction flags by sign (sprint and the server's input
/// packet read them), and the exact move vector when it isn't a key's (a stick's).
fn input_keys(input: &PlayerInput) -> Option<Keys> {
    if !(input.forward.is_finite() && input.strafe.is_finite()) {
        return None;
    }
    let forward = input.forward.clamp(-1.0, 1.0);
    let strafe = input.strafe.clamp(-1.0, 1.0);
    let key = |v: f32| v == 0.0 || v.abs() == 1.0;
    Some(Keys {
        forward: forward > 0.0,
        backward: forward < 0.0,
        left: strafe > 0.0,
        right: strafe < 0.0,
        jump: input.jump,
        shift: input.sneak,
        sprint: input.sprint,
        analog: (!key(forward) || !key(strafe)).then_some([strafe, forward]),
        ..Keys::default()
    })
}

/// `LocalPlayer.aiStep`'s sprint: it needs a forward impulse (`hasForwardImpulse`).
fn sprints(input: &PlayerInput) -> bool {
    input.sprint && input.forward > 1.0e-5
}

/// A box from `[min_x, min_y, min_z, max_x, max_y, max_z]`, when its corners are numbers in order.
fn aabb_of(b: [f64; 6]) -> Option<Aabb> {
    (b.iter().all(|v| v.is_finite()) && b[0] <= b[3] && b[1] <= b[4] && b[2] <= b[5])
        .then(|| Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])))
}

fn corners(b: Aabb) -> [f64; 6] {
    let (lo, hi) = (b.min_position(), b.max_position());
    [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z]
}

/// What a body's tick reached, as the mod API answers it.
fn simulated_move(body: &PlayerMotion) -> SimulatedMove {
    let (p, v) = (body.position, body.velocity);
    let mut result = SimulatedMove::default();
    result.position = [p.x, p.y, p.z];
    result.velocity = [v.x, v.y, v.z];
    result.on_ground = body.ground.on_ground;
    result.horizontal_collision = body.collision.horizontal;
    result.sprinting = body.sprinting;
    result
}

/// The flags `ServerboundPlayerInputPacket` would carry for `input` (forward 1, backward 2,
/// left 4, right 8, jump 16, shift 32, sprint 64), as the guest keeps the last ones.
fn input_flags(input: &PlayerInput) -> u8 {
    ((input.forward > 0.0) as u8)
        | (((input.forward < 0.0) as u8) << 1)
        | (((input.strafe > 0.0) as u8) << 2)
        | (((input.strafe < 0.0) as u8) << 3)
        | ((input.jump as u8) << 4)
        | ((input.sneak as u8) << 5)
        | ((input.sprint as u8) << 6)
}

// Native mods use these; nothing in Horizon does.
impl Game<'_> {
    /// One tick of the server player's own movement from `input`, as their client would play
    /// it (`LocalPlayer.aiStep` and `Player.travel`): walking and strafing (`forward` and
    /// `strafe`, -1..1), jumping, sneaking (slower, and held at edges), sprinting (with a
    /// forward input only), looking `yaw` and `pitch`; gravity, friction, block speed factors,
    /// stepping up, swimming and climbing as the server's movement prediction replays a client
    /// tick. A fake player is simulated too, from its own body. It starts from where the
    /// player is now, with `input.velocity` when given (the velocity the last call returned:
    /// the server doesn't keep a bot's own), else the server's copy. Nothing is changed: the
    /// player stays where they are until the mod moves them (a move packet from its bot,
    /// `native_teleport_player`, or `player_apply_move` for a fake), and the level is only
    /// read.
    ///
    /// None off a server, for a player not here (another level than the one in place, a
    /// guest out of reach inside another player's hook, where the hub is taken out), dead, a
    /// spectator or riding, an input that is not a number, and when the movement code fails.
    /// API @API:player_bots@.
    pub(super) fn player_simulate_move(
        &mut self,
        player: mod_api::PlayerRef,
        input: PlayerInput,
    ) -> Option<SimulatedMove> {
        let body = self.native_bot_tick(player, input, false)?;
        Some(simulated_move(&body))
    }

    /// One tick of `input` on `player`'s body, from where it stands, as the client's own
    /// movement code plays it. `held_up` (`PlayerRef::hold_up`): it doesn't fall in this tick, nor
    /// is a landing one. Nothing is written: the body comes back for the caller.
    fn native_bot_tick(
        &mut self,
        player: mod_api::PlayerRef,
        input: PlayerInput,
        held_up: bool,
    ) -> Option<PlayerMotion> {
        if !self.native_authoritative() || !(input.yaw.is_finite() && input.pitch.is_finite()) {
            return None;
        }
        if input
            .velocity
            .is_some_and(|v| !v.iter().all(|c| c.is_finite()))
        {
            return None;
        }
        let keys = input_keys(&input)?;
        let mut body = self.native_bot_body(player)?;
        body.yaw = input.yaw;
        body.pitch = input.pitch.clamp(-90.0, 90.0);
        if let Some([x, y, z]) = input.velocity {
            body.velocity = Vec3::new(x, y, z);
        }
        if held_up {
            // Further below zero than one tick can fall: a landing in it has fallen nothing.
            body.fall_distance = -1.0E6;
        }
        // The client and guest replay also use these boxes for both wall escape and travel.
        let mut mod_boxes = Vec::new();
        self.add_player_mod_boxes(&mut mod_boxes, player.entity().id(), None);
        body.nudge = crate::game::closest_space_nudge(
            &body,
            &self.world,
            self.mob_suffocation(),
            &mod_boxes,
        );
        MotionWorld {
            entities: &mod_boxes,
            player: &mut body,
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            tag_items: Some(world_items!(self)),
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            block_registries: Some(&self.pack.block_registries),
        }
        .replayed_tick(keys, sprints(&input))
        .ok()?;
        if held_up {
            body.fall_distance = 0.0;
        }
        Some(body)
    }

    /// Runs one tick of `input` on the fake `player` and keeps it: the body, position, look,
    /// ground, sprint and input flags are the ones a client's move would leave. A real
    /// player's client owns its movement, so only a fake takes it, and not inside a turn,
    /// where its state is swapped out.
    pub(super) fn player_apply_move(
        &mut self,
        player: mod_api::PlayerRef,
        input: PlayerInput,
    ) -> Option<SimulatedMove> {
        if !self.lan_guest_swaps.is_empty() {
            return None;
        }
        let index = self.fake_guest_index(player)?;
        let hub = &self.lan.as_ref()?.hub;
        let held_up = hub.held_up(&hub.guests[index]);
        let body = self.native_bot_tick(player, input, held_up)?;
        let result = simulated_move(&body);
        // The tick's own state, as the guest record keeps it for the next call and for the
        // server's tick: a shift input, a double jump's flight, and a glide that started or
        // ended. Events are for a connection's turn, which a fake never takes, so they are
        // cleared before the body is kept.
        let (sneaking, flying, fall_flying) = (body.shift_key_down, body.flying, body.fall_flying);
        let mut body = body;
        body.events.clear();
        let host = self.lan.as_mut()?;
        host.hub.guests.update(index, |g| {
            g.previous_position = g.position;
            g.position = result.position;
            g.yaw = body.yaw;
            g.pitch = body.pitch;
            g.head_yaw = body.yaw;
            g.on_ground = result.on_ground;
            g.sprinting = result.sprinting;
            g.sneaking = sneaking;
            g.abilities.flying = flying;
            g.fall_flying = fall_flying;
            g.input = input_flags(&input);
            g.motion = Some(Box::new(body));
        });
        Some(result)
    }

    /// The fake `player` in the level in place, as its connectionless guest record.
    fn fake_guest_index(&self, player: mod_api::PlayerRef) -> Option<usize> {
        let host = self.lan.as_ref()?;
        host.hub.guests.iter().position(|g| {
            g.is_fake()
                && g.uuid == player.fields().uuid
                && g.entity_id as u32 == player.fields().entity.id()
                && g.dimension == self.dim.id()
        })
    }

    /// A copy of the body of server player `player` in the level in place, as it stands now: the
    /// acting player's swapped in, or a guest's as `lan_actions` swaps it in.
    fn native_bot_body(&self, player: mod_api::PlayerRef) -> Option<PlayerMotion> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        if self.native_acting_player() == Some(player) {
            self.lan_acting?;
            let p = self.player.as_ref()?;
            return (p.health.health() > 0.0 && !p.spectator && self.riding.is_none())
                .then(|| p.clone());
        }
        if self.lan_acting.is_some() {
            return None;
        }
        let guests = &self.lan.as_ref()?.hub.guests;
        let g = guests.get(guests.identity_index(player.uuid(), player.entity().id())?)?;
        // A fake has no connection, but the server still holds its body: a bot drives it.
        if !(g.participates_online() || g.is_fake())
            || !g.placed
            || g.dead
            || g.dimension != self.dim.id()
            || g.vehicle.is_some()
            || g.spectator()
        {
            return None;
        }
        let mut body = g.motion.as_deref()?.clone();
        body.position = Vec3::new(g.position[0], g.position[1], g.position[2]);
        body.ground.on_ground = g.on_ground;
        body.yaw = g.yaw;
        body.pitch = g.pitch;
        body.sprinting = g.sprinting;
        body.may_fly = g.creative();
        body.flying = g.abilities.flying;
        body.flying_speed = g.abilities.flying_speed;
        body.fall_flying = g.fall_flying;
        let mainhand = g.inventory.get(g.selected).and_then(Option::as_ref);
        body.glider = super::glide_wear::gliding_slots(
            self.res.items(),
            &g.armor,
            mainhand,
            g.offhand.as_ref(),
        )
        .next()
        .is_some();
        Some(body)
    }

    /// The block collision boxes in `aabb` (`[min_x, min_y, min_z, max_x, max_y, max_z]`) of the
    /// level `dimension`, as `CollisionGetter.getBlockCollisions(null, aabb)` gives them: each block's
    /// collision shape that shares volume with the box, as world-space boxes (a stair gives two,
    /// a fence its post), under the empty collision context (no entity: scaffolding and powder
    /// snow as for nothing standing on them). Entities and the world border are not in it. For a
    /// bot's own collision checks and pathfinding. None as for `scan_block_collisions`: on a
    /// server another level than the one in place, on a client a level it neither shows nor
    /// views, a box that isn't a box (not numbers, or min past max), and one over about a
    /// million blocks. API @API:player_bots@.
    pub(super) fn level_collision_boxes(
        &self,
        level: mod_api::LevelRef,
        aabb: [f64; 6],
    ) -> Option<Vec<[f64; 6]>> {
        let mut boxes = Vec::new();
        self.scan_block_collisions(level, aabb, |found| {
            boxes.extend(found.iter().copied().map(corners));
            ControlFlow::Continue(())
        })?;
        Some(boxes)
    }

    /// Whether any block collision shape is in `aabb`, the block half of
    /// `CollisionGetter.noCollision` negated: `level_collision_boxes`'s walk, stopped at the
    /// first shape. None as for that.
    pub(super) fn level_has_collisions(
        &self,
        level: mod_api::LevelRef,
        aabb: [f64; 6],
    ) -> Option<bool> {
        let mut any = false;
        self.scan_block_collisions(level, aabb, |found| {
            any = !found.is_empty();
            if any {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })?;
        Some(any)
    }

    /// `Level.getBlockCollisions(null, aabb)`'s walk, each block's world-space boxes to `visit`
    /// until it breaks. None for a box that isn't one, one over `COLLISION_CELLS` and a read
    /// error; on a server for another level than the one in place, on a client for a level
    /// `client_view_world` doesn't name and a walk that reaches a column the client doesn't
    /// hold (vanilla's walk passes a missing chunk as empty).
    fn scan_block_collisions(
        &self,
        level: mod_api::LevelRef,
        aabb: [f64; 6],
        mut visit: impl FnMut(&[Aabb]) -> ControlFlow<()>,
    ) -> Option<()> {
        let bounds = aabb_of(aabb)?;
        let mut scene = self.collision_columns(level)?;
        let Ok(scan) = BlockCollisionScan::new(
            &mut scene,
            CollisionContext::empty(false),
            bounds,
            false,
            COLLISION_CELLS,
        ) else {
            return None;
        };
        for hit in scan {
            let Ok(hit) = hit else {
                return None;
            };
            if visit(hit.shape.boxes()).is_break() {
                break;
            }
        }
        Some(())
    }
}

impl<'r> Game<'r> {
    /// All three collision reads walk the level in place on a server or the client's own
    /// or viewed world. A missing column is empty on a server and unknown on a client.
    fn collision_columns(&self, level: mod_api::LevelRef) -> Option<ScanColumns<'_, 'r>> {
        let (world, refuse_missing) = if self.is_logical_server() {
            (self.level_in_place(level).then_some(&self.world)?, false)
        } else {
            (self.client_view_world(level)?, true)
        };
        Some(ScanColumns {
            scene: SceneCollisions {
                world,
                binding: self.collision,
                subject: None,
            },
            refuse_missing,
            ignored: [None; 2],
        })
    }
}

/// The world a collision scan walks: a client's columns refuse the walk where one is missing,
/// since the client cannot know what the server holds there.
struct ScanColumns<'w, 'r> {
    scene: SceneCollisions<'w, 'r>,
    refuse_missing: bool,
    /// The rail support and uphill neighbour ignored by an experimental minecart.
    ignored: [Option<BlockPos>; 2],
}

impl<'w> BlockCollisionWorld for ScanColumns<'w, '_> {
    type Error = io::Error;
    type Chunk = &'w horizon_client::chunk::Chunk;
    fn collision_chunk(&mut self, p: ChunkPos) -> io::Result<Option<Self::Chunk>> {
        match self.scene.collision_chunk(p)? {
            None if self.refuse_missing => Err(io::Error::other(
                "collision scan reached a column the client does not hold",
            )),
            chunk => Ok(chunk),
        }
    }
    fn collision_block(&mut self, chunk: Self::Chunk, p: BlockPos) -> io::Result<CollisionBlock> {
        let mut block = self.scene.collision_block(chunk, p)?;
        block.empty_shape |= self.ignored.contains(&Some(p));
        Ok(block)
    }
    fn is_suffocating(
        &mut self,
        chunk: Self::Chunk,
        block: CollisionBlock,
        p: BlockPos,
    ) -> io::Result<bool> {
        self.scene.is_suffocating(chunk, block, p)
    }
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        p: BlockPos,
        context: &CollisionContext<'_>,
    ) -> io::Result<VoxelShape> {
        self.scene.context_shape(block, p, context)
    }
    fn may_reach_out(&mut self, chunk: Self::Chunk, section_y: i32) -> io::Result<bool> {
        self.scene.may_reach_out(chunk, section_y)
    }
    fn section_is_empty(&mut self, chunk: Self::Chunk, section_y: i32) -> io::Result<bool> {
        self.scene.section_is_empty(chunk, section_y)
    }
    fn missing_chunks_stay_missing(&self) -> bool {
        self.scene.missing_chunks_stay_missing()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(forward: f32, strafe: f32) -> PlayerInput {
        let mut input = PlayerInput::default();
        input.forward = forward;
        input.strafe = strafe;
        input
    }

    #[test]
    fn keys_follow_the_signs() {
        let k = input_keys(&input(1.0, -1.0)).unwrap();
        assert!(k.forward && !k.backward && k.right && !k.left);
        assert!(
            k.analog.is_none(),
            "full keys use the keyboard's own vector"
        );
        let k = input_keys(&input(-1.0, 0.0)).unwrap();
        assert!(k.backward && !k.forward && !k.left && !k.right);
    }

    #[test]
    fn partial_input_is_a_stick() {
        let k = input_keys(&input(0.5, 0.0)).unwrap();
        assert!(k.forward);
        assert_eq!(k.analog, Some([0.0, 0.5]));
        let k = input_keys(&input(3.0, -7.0)).unwrap();
        assert!(k.analog.is_none(), "clamped to full keys");
    }

    #[test]
    fn non_numbers_are_refused() {
        assert!(input_keys(&input(f32::NAN, 0.0)).is_none());
        assert!(input_keys(&input(0.0, f32::INFINITY)).is_none());
    }

    #[test]
    fn input_flags_are_the_packet_bits() {
        let mut i = input(1.0, -1.0);
        i.jump = true;
        i.sneak = true;
        i.sprint = true;
        assert_eq!(input_flags(&i), 1 | 8 | 16 | 32 | 64);
        assert_eq!(input_flags(&input(-1.0, 1.0)), 2 | 4);
    }

    #[test]
    fn sprint_needs_forward() {
        let mut i = input(0.0, 1.0);
        i.sprint = true;
        assert!(!sprints(&i));
        i.forward = -1.0;
        assert!(!sprints(&i));
        i.forward = 1.0;
        assert!(sprints(&i));
        i.sprint = false;
        assert!(!sprints(&i));
    }

    #[test]
    #[ignore = "daily"]
    fn player_simulation_uses_exact_identity_and_preserves_eligibility() {
        use super::super::native_guest_turn_tests::with_guests;
        use horizon_client::{
            chunk::Chunk,
            lan::guest::{CREATIVE, Guest, SPECTATOR},
            motion::PlayerMotion,
        };
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;

        fn edit_guest(game: &mut Game<'_>, conn: u32, edit: impl FnOnce(&mut Guest)) {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, edit)
                .unwrap();
        }

        with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let player = game.player(12).unwrap();
            let other = game.player(13).unwrap();
            let mut motion = PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap();
            motion.ground.on_ground = true;
            edit_guest(game, 12, |guest| {
                guest.motion = Some(Box::new(motion));
                guest.on_ground = true;
            });
            let other_position = Vec3::new(11.0, 64.0, 13.0);
            let mut other_motion = PlayerMotion::new(game.motion, other_position).unwrap();
            other_motion.ground.on_ground = true;
            edit_guest(game, 13, |guest| {
                guest.position = other_position.components();
                guest.motion = Some(Box::new(other_motion));
                guest.on_ground = true;
            });

            let before = {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                let motion = guest.motion.as_deref().unwrap();
                (
                    guest.position,
                    guest.on_ground,
                    guest.yaw,
                    guest.pitch,
                    guest.sprinting,
                    motion.position,
                    motion.velocity,
                )
            };
            let result = game.player_simulate_move(player, input(0.0, 0.0)).unwrap();
            assert_eq!(result.position[0], 3.0);
            assert_eq!(result.position[2], 5.0);
            assert!(
                result
                    .position
                    .iter()
                    .chain(result.velocity.iter())
                    .all(|value| value.is_finite())
            );
            let after = {
                let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                let motion = guest.motion.as_deref().unwrap();
                (
                    guest.position,
                    guest.on_ground,
                    guest.yaw,
                    guest.pitch,
                    guest.sprinting,
                    motion.position,
                    motion.velocity,
                )
            };
            assert_eq!(after, before, "simulation must not change the guest");

            let stale = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(player.entity().epoch().get() + 1),
                    player.entity().id(),
                ),
                player.uuid(),
            );
            let wrong_entity = mod_api::__private::game::player_ref(other.entity(), player.uuid());
            assert!(game.player_simulate_move(stale, input(0.0, 0.0)).is_none());
            assert!(
                game.player_simulate_move(wrong_entity, input(0.0, 0.0))
                    .is_none()
            );

            let level = game.level(game.dim.id()).unwrap();
            game.next_entity = 1000;
            let fake = game.fake_player(level, 999, "bot_fake").unwrap();
            let mut turned = input(0.0, 0.0);
            turned.yaw = 90.0;
            turned.pitch = 10.0;
            let predicted = game.player_simulate_move(fake, turned).unwrap();
            assert!(
                predicted
                    .position
                    .iter()
                    .chain(predicted.velocity.iter())
                    .all(|value| value.is_finite())
            );
            let applied = game.player_apply_move(fake, turned).unwrap();
            assert_eq!(applied, predicted, "the applied tick is the predicted one");
            let after = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == 999)
                .unwrap();
            assert_eq!(after.position, applied.position);
            assert_eq!((after.yaw, after.pitch), (90.0, 10.0));
            assert_eq!(after.on_ground, applied.on_ground);
            assert_eq!(after.sprinting, applied.sprinting);
            assert_eq!(
                after.motion.as_ref().unwrap().velocity,
                Vec3::new(
                    applied.velocity[0],
                    applied.velocity[1],
                    applied.velocity[2]
                )
            );
            let mut sneaking = input(0.0, 0.0);
            sneaking.sneak = true;
            game.player_apply_move(fake, sneaking).unwrap();
            let after = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == 999)
                .unwrap();
            assert!(
                after.sneaking && after.motion.as_ref().unwrap().shift_key_down,
                "the guest keeps the shift input the tick applied"
            );
            assert!(
                after.motion.as_ref().unwrap().events.is_empty(),
                "a fake's stored body keeps no events for a turn it never takes"
            );
            let conn = after.conn;
            edit_guest(game, conn, |guest| {
                guest.game_mode = CREATIVE;
                guest.abilities.flying = false;
                guest.sneaking = false;
            });
            let mut jump = input(0.0, 0.0);
            jump.jump = true;
            game.player_apply_move(fake, jump).unwrap();
            game.player_apply_move(fake, input(0.0, 0.0)).unwrap();
            game.player_apply_move(fake, jump).unwrap();
            let after = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == 999)
                .unwrap();
            assert!(
                after.abilities.flying,
                "a creative double jump toggles the guest's flight"
            );
            assert_eq!(
                after.motion.as_ref().unwrap().flying,
                after.abilities.flying,
                "the stored body keeps the flight the toggle set"
            );
            assert!(
                game.player_apply_move(player, turned).is_none(),
                "a real player's client owns its movement"
            );
            // It falls, unless a mod holds it up (`PlayerRef::hold_up`).
            edit_guest(game, conn, |guest| {
                guest.abilities.flying = false;
                guest.position = [8.5, 100.0, 8.5];
            });
            let chunk = horizon_client::chunk::Chunk::empty(0, 0);
            game.streaming.insert_remote(&mut game.world, chunk);
            let mut fallen = |held: bool| {
                if held {
                    assert!(game.player_hold_up(fake));
                }
                for _ in 0..2 {
                    game.player_apply_move(fake, input(0.0, 0.0)).unwrap();
                }
                let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                guest.motion.as_ref().unwrap().fall_distance
            };
            let fell = fallen(false);
            assert!(fell > 0.0, "{fell}");
            assert_eq!(fallen(true), 0.0);
            // Nor does a landing hurt it, even one that falls the whole way in its one tick.
            let stone = game.pack.assets.registry.default_state("minecraft:stone");
            game.world.set(8, 63, 8, stone.unwrap()).unwrap();
            let mut lands = |held: bool| {
                game.lan.as_mut().unwrap().hub.ticks += 40;
                edit_guest(game, conn, |guest| {
                    guest.game_mode = 0;
                    guest.position = [8.5, 80.0, 8.5];
                    guest.on_ground = false;
                    guest.motion.as_mut().unwrap().fall_distance = 0.0;
                });
                if held {
                    assert!(game.player_hold_up(fake));
                }
                let health = |game: &Game<'_>| {
                    let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    guest.motion.as_ref().unwrap().health.health()
                };
                let before = health(game);
                let mut dive = input(0.0, 0.0);
                dive.velocity = Some([0.0, -20.0, 0.0]);
                assert!(game.player_apply_move(fake, dive).unwrap().on_ground);
                before - health(game)
            };
            assert_eq!(lands(true), 0.0);
            let hurt = lands(false);
            assert!(hurt > 0.0, "{hurt}");
            assert!(game.player_remove_fake(fake));
            assert!(game.player_apply_move(fake, turned).is_none());
            assert!(game.player_simulate_move(fake, turned).is_none());

            edit_guest(game, 12, |guest| guest.placed = false);
            assert!(game.player_simulate_move(player, input(0.0, 0.0)).is_none());
            edit_guest(game, 12, |guest| guest.placed = true);
            edit_guest(game, 12, |guest| guest.dead = true);
            assert!(game.player_simulate_move(player, input(0.0, 0.0)).is_none());
            edit_guest(game, 12, |guest| guest.dead = false);
            edit_guest(game, 12, |guest| {
                guest.dimension = "minecraft:the_nether".into()
            });
            assert!(game.player_simulate_move(player, input(0.0, 0.0)).is_none());
            let dimension = game.dim.id().to_owned();
            edit_guest(game, 12, |guest| guest.dimension = dimension.into());
            edit_guest(game, 12, |guest| guest.vehicle = Some(500));
            assert!(game.player_simulate_move(player, input(0.0, 0.0)).is_none());
            edit_guest(game, 12, |guest| guest.vehicle = None);
            edit_guest(game, 12, |guest| guest.game_mode = SPECTATOR);
            assert!(game.player_simulate_move(player, input(0.0, 0.0)).is_none());
            edit_guest(game, 12, |guest| guest.game_mode = 0);

            let (acting, outer) = game
                .as_guest(12, |game| {
                    (
                        game.player_simulate_move(player, input(0.0, 0.0)),
                        game.player_simulate_move(other, input(0.0, 0.0)),
                    )
                })
                .unwrap();
            assert!(
                acting.is_some(),
                "the acting guest uses its swapped-in body"
            );
            assert!(
                outer.is_none(),
                "a displaced outer guest remains unavailable"
            );
        });
    }

    #[test]
    fn boxes_round_trip_and_bad_boxes_are_refused() {
        let b = [0.0, 1.0, 2.0, 3.0, 4.5, 6.0];
        assert_eq!(corners(aabb_of(b).unwrap()), b);
        assert!(aabb_of([1.0, 0.0, 0.0, 0.0, 1.0, 1.0]).is_none());
        assert!(aabb_of([0.0, f64::NAN, 0.0, 1.0, 1.0, 1.0]).is_none());
    }
}
