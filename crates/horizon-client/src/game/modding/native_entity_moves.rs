//! Moving and turning an entity for native server mods, through an
//! `EntityRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387):
//! teleport, rotation, head yaw, facing, size and pushes. Writes move the
//! entity as `/tp` and `/rotate` do, so clients see it as they see those.
//! Reads return `None`, writes false, for a stale handle or on a client.
use super::entity::{Entity as _, EntityHandle, with_entity, with_entity_mut};
use super::{
    Dim, Game,
    commands::{Target, entity_pitch},
    vehicle_teleport::TeleportMotion,
};
use horizon_client::{motion::MotionWorld, raw_payloads::Endpoint};
use horizon_core::geometry::Vec3;
use horizon_protocol::player_displacement::{self, Displacement};
use horizon_world::entity_move::MoverType;
use mod_api::{EntityRef, PayloadBytes, PayloadId, PlayerRef};

/// `Level.isInSpawnableBounds` and `/tp`'s limits: 30,000,000 blocks out,
/// 20,000,000 up or down.
pub(in crate::game) fn in_bounds([x, y, z]: [f64; 3]) -> bool {
    (-30_000_000.0..30_000_000.0).contains(&x)
        && (-30_000_000.0..30_000_000.0).contains(&z)
        && (-20_000_000.0..20_000_000.0).contains(&y)
}

/// `Direction.fromYRot`: the horizontal direction a yaw faces.
pub(super) fn facing(yaw: f32) -> &'static str {
    const BY_2D: [&str; 4] = ["south", "west", "north", "east"];
    BY_2D[((f64::from(yaw) / 90.0 + 0.5).floor() as i32 & 3) as usize]
}

impl Game<'_> {
    /// `Entity.move(SELF)`: immediate collision-resolved displacement, not a
    /// teleport or an addition to the body's velocity.
    pub(super) fn entity_move_self(&mut self, entity: EntityRef, [x, y, z]: [f64; 3]) -> bool {
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        if self.target_level(target) != self.dim
            || !self
                .target_position(target)
                .is_some_and(|[px, py, pz]| in_bounds([px + x, py + y, pz + z]))
        {
            return false;
        }
        let delta = Vec3::new(x, y, z);
        match target {
            Target::Player => self
                .lan_acting
                .is_some_and(|conn| self.move_acting_player(conn, delta)),
            Target::Guest(conn) => {
                if self
                    .lan
                    .as_ref()
                    .and_then(|h| h.hub.guest(conn))
                    .and_then(|g| g.next_player_displacement())
                    .is_none()
                {
                    return false;
                }
                self.as_guest(conn, |game| game.move_acting_player(conn, delta))
                    .unwrap_or(false)
            }
            _ => {
                if self.passenger_vehicle_target(target).is_some()
                    || matches!(target, Target::General(_))
                        && self.native_vehicle_id(target).is_some()
                {
                    return false;
                }
                self.native_walk_entity(entity.id())
                    .is_some_and(|handle| self.move_unridden_entity(handle, delta))
            }
        }
    }

    fn move_acting_player(&mut self, conn: u32, delta: Vec3) -> bool {
        use super::move_gate::MoveWho;
        let Some((sequence, sender)) = self.lan.as_ref().and_then(|h| {
            let guest = h.hub.guest(conn)?;
            Some((guest.next_player_displacement()?, guest.sender.clone()))
        }) else {
            return false;
        };
        let Some(player) = self
            .player
            .as_ref()
            .filter(|p| !p.teleported && !p.health.dead_or_dying())
        else {
            return false;
        };
        if self.riding.is_some() {
            return false;
        }
        let saved_player = player.clone();
        let pending_len = horizon_client::block_contact::pending_len();
        let from = saved_player.position;
        let gate = self.entity_move(MoveWho::Player, MoverType::SelfMovement, delta);
        if gate.skipped() || !in_bounds(from.add_vector(gate.delta()).components()) {
            return false;
        }
        let result = self.with_displacement_motion(|motion| motion.move_player_displacement(&gate));
        let player = self.player.as_mut().unwrap();
        let at = player.position;
        if result.is_err() || !in_bounds(at.components()) {
            // An unsuccessful sweep must not leave partial physics mutations,
            // queued block-contact writes, or a position discrepancy for teleport handling.
            *player = saved_player;
            horizon_client::block_contact::truncate_pending(pending_len);
            return false;
        }
        let on_ground = player.ground.on_ground;
        let collision = player.collision;
        let moved = at.subtract(from);
        if moved == Vec3::ZERO {
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| {
                    g.on_ground = on_ground;
                    g.horizontal_collision = collision.horizontal;
                    g.vertical_collision = collision.vertical;
                    g.vertical_collision_below = collision.below;
                    g.rests_on_ground = on_ground;
                });
            }
            return true;
        }
        let entity = player.entity_id as u32;
        let result = self.queue_current_payload(
            Endpoint::server(sender.clone()),
            &PayloadId(player_displacement::CHANNEL.into()),
            PayloadBytes(player_displacement::encode(Displacement {
                sequence,
                delta: moved.components(),
            })),
        );
        if result.is_err() {
            *self.player.as_mut().unwrap() = saved_player;
            horizon_client::block_contact::truncate_pending(pending_len);
            sender.close();
            return false;
        }
        // Publish the server body's position to tracking immediately, not as
        // a position discrepancy for `leave_guest` to turn into a teleport.
        if let Some(host) = self.lan.as_mut() {
            let tick = host.hub.ticks;
            host.hub.update_guest(conn, |g| {
                g.record_player_displacement(
                    sequence,
                    tick,
                    from.components(),
                    at.components(),
                    on_ground,
                );
                g.horizontal_collision = collision.horizontal;
                g.vertical_collision = collision.vertical;
                g.vertical_collision_below = collision.below;
            });
        }
        self.entity_section_moved_id(entity);
        true
    }

    pub(super) fn remote_player_displacement(&mut self, data: &[u8]) -> horizon_client::Result<()> {
        let displacement = player_displacement::decode(data)?;
        let [x, y, z] = displacement.delta;
        let delta = Vec3::new(x, y, z);
        if let Some(player) = self.player.as_ref().filter(|_| self.riding.is_none()) {
            let from = player.position;
            if in_bounds(from.add_vector(delta).components()) {
                self.with_displacement_motion(|motion| motion.predict_player_displacement(delta))?;
            }
            let player = self.player.as_ref().unwrap();
            let (position, id) = (player.position, player.entity_id as u32);
            let moved = position.subtract(from);
            self.previous_position = self.previous_position.add_vector(moved);
            if let Some(remote) = self.remote.as_mut() {
                // The server already knows about this translation, but not any walking
                // the client hasn't reported, or a local obstruction the server didn't see.
                remote.position_sender.displace_baseline(delta);
                // And the base a relative teleport counts from after a client mod's move.
                if let Some(base) = remote.local_position_base.as_mut() {
                    *base = base.add_vector(delta);
                }
                if moved.subtract(delta).length_squared() > 1.0e-12 {
                    remote.position_sender.request_position();
                }
            }
            self.entity_section_moved_id(id);
        }
        if self.replay.playing() {
            return Ok(());
        }
        self.send_payload_to_server(
            &PayloadId(player_displacement::CHANNEL.into()),
            PayloadBytes(displacement.sequence.to_be_bytes().to_vec()),
        )
        .map_err(|e| format!("acknowledge player displacement: {e:?}"))?;
        Ok(())
    }

    pub(super) fn with_displacement_motion<R>(
        &mut self,
        f: impl FnOnce(&mut MotionWorld<'_, '_, '_>) -> R,
    ) -> R {
        let entities = self.player_entity_collisions();
        f(&mut MotionWorld {
            entities: &entities,
            player: self.player.as_mut().expect("checked player body"),
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            tag_items: Some(world_items!(self)),
            block_registries: Some(&self.pack.block_registries),
        })
    }

    /// Moves the entity to `pos` in its level (`Entity.teleportTo`), as
    /// `/tp` does, except vanilla's `resetCamera` stays false here (this is a
    /// mod-API move, not the command): a player is placed there and told, a rider gets off. With
    /// `rotation` (yaw, pitch in degrees) it also turns. False for a position
    /// outside the world's bounds, for wall-mounted entities or dragon parts, or when the
    /// requested rotation cannot be stored.
    pub(super) fn entity_teleport_to(
        &mut self,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        let Some(t) = self.teleport_target(entity, pos, rotation) else {
            return false;
        };
        if !self.teleport_to_relative(t, pos, rotation, [false; 3], true, false) {
            return false;
        }
        self.teleport_stops(t);
        true
    }
    /// Moves the entity `offset` whole blocks with what it is tied to: what rides it, the blocks it
    /// remembers (a mob's home, bed and meeting bell, a bee's hive and flower, ...) and the
    /// knot its leash is tied to, so nothing it holds breaks. Its motion is kept (a cart's too,
    /// unclamped) and its path given up. A guest riding it still gets the vehicle's teleport
    /// packet, as `/tp` sends one (`Entity.sendTeleportTransitionToRidingPlayers`): that client
    /// drives the vehicle itself, so without it its next `MoveVehicle` would undo the move.
    /// False for a player, a rider (move its vehicle), wall-mounted entities, dragon parts, a
    /// leash knot or a fishing hook (no placement this call could move), a destination outside
    /// the world's bounds, a stale handle, or on a client.
    pub(super) fn entity_move_by(&mut self, entity: EntityRef, offset: [i32; 3]) -> bool {
        let Some(t) = self.native_entity_target(entity) else {
            return false;
        };
        if matches!(
            t,
            Target::Player
                | Target::Guest(_)
                | Target::Frame(_)
                | Target::Painting(_)
                | Target::DragonPart(_)
                | Target::Hook(_)
                | Target::Knot(_)
        ) {
            return false;
        }
        // A summoned knot with leads on it moves with what is tied to it, as a lead's own does.
        if let Target::Other(id) = t
            && self.knot_ids.values().any(|&knot| knot == id)
        {
            return false;
        }
        if matches!(t, Target::Mob(_) | Target::General(_)) && self.native_vehicle_id(t).is_some() {
            return false;
        }
        let Some(pos) = self.target_position(t) else {
            return false;
        };
        let to = [0, 1, 2].map(|i| pos[i] + f64::from(offset[i]));
        if !in_bounds(to) {
            return false;
        }
        // The mobs that move: this one, if it is a mob, and every mob riding it, however deep.
        // A declared vehicle can sit anywhere between the mob and the root.
        let root = super::native_entities::target_id(t);
        let moved: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| {
                Some(m.id) == root
                    || (m.extra.mount.is_some()
                        && self.native_root_vehicle_id(m.id, Target::Mob(m.id)) == root)
            })
            .map(|m| m.id)
            .collect();
        // A leashed boat's own knot moves with it, as a moved mob's does below.
        let mut knots = Vec::new();
        if let Target::Boat(id) = t
            && let Some(boat) = self.boats.iter().find(|b| b.id == id)
            && let Some(horizon_client::mobs::leash::Holder::Knot(fence)) = boat.leash
        {
            knots.push(fence);
        }
        // A teleport in the entity's own level takes its passengers along and keeps its motion.
        // The motion is read unclamped (`transition_motion` clamps a cart's, as a `Keep`
        // transition carries it): this call keeps the motion the entity had, cart included.
        let motion = root.and_then(|id| {
            self.in_target_level(t, |g| {
                let h = g.native_walk_entity(id)?;
                Some(with_entity!(g, h, e => e.velocity()))
            })
            .flatten()
        });
        if !self.teleport_to_relative(t, to, None, [false; 3], false, false) {
            return false;
        }
        if let Some(motion) = motion {
            self.restore_transition_motion(t, motion);
        }
        for mob in self.mobs.iter_mut().filter(|m| moved.contains(&m.id)) {
            mob.ai.nav.stop();
            shift_remembered(mob, offset);
            if let Some(horizon_client::mobs::leash::Holder::Knot(fence)) = mob.extra.leash {
                knots.push(fence);
            }
        }
        self.move_knots(knots, offset);
        true
    }
    /// Collided displacement (`Entity.move(cause, delta)`): runs the `entity_move`
    /// gate once, moves `noPhysics` bodies through walls, enforces the piston per-tick
    /// axis limit for `MoveCause::Piston`, and resolves against blocks, world border
    /// and solid entities. For a connected player, applies the collided move and sends
    /// a relative `PlayerPosition` teleport so client rotation and velocity stay intact.
    pub(super) fn entity_displace(
        &mut self,
        entity: EntityRef,
        delta: [f64; 3],
        cause: mod_api::MoveCause,
    ) -> Option<[f64; 3]> {
        if !self.is_logical_server() || !delta.iter().all(|v| v.is_finite() && v.abs() <= 64.0) {
            return None;
        }
        let mover = horizon_client::move_gate::mover_of(cause)?;
        let target = self.native_entity_target(entity)?;
        let vec = Vec3::new(delta[0], delta[1], delta[2]);
        if matches!(target, Target::Player | Target::Guest(_)) {
            return self.displace_player(target, vec, mover);
        }
        let id = entity.id();
        let handle = self.native_walk_entity(id)?;
        // A rider's next seating or a driver's MoveVehicle would undo the move.
        let rides = match handle {
            EntityHandle::Mob(i) => self.mobs[i].extra.mount,
            EntityHandle::ArmorStand(i) => self.armor_stands[i].vehicle,
            EntityHandle::General(i) => self.resident_entities.general.rows[i].mount,
            _ => self.passenger_object_vehicle(id),
        };
        if rides.is_some() || self.aboard_passenger_count(id) != 0 {
            return None;
        }
        let moved = self.displace_walk_entity(handle, vec, mover)?;
        Some([moved.x, moved.y, moved.z])
    }
    fn displace_player(
        &mut self,
        target: Target,
        delta: Vec3,
        mover: horizon_world::entity_move::MoverType,
    ) -> Option<[f64; 3]> {
        let conn = match target {
            Target::Player => self.lan_acting?,
            Target::Guest(conn) => conn,
            _ => return None,
        };
        self.in_target_level(target, |g| g.displace_player_in_level(conn, delta, mover))?
    }
    fn displace_player_in_level(
        &mut self,
        conn: u32,
        delta: Vec3,
        mover: horizon_world::entity_move::MoverType,
    ) -> Option<[f64; 3]> {
        use super::move_gate::MoveWho;
        use horizon_client::collisions::{EntityCollisions, SceneCollisions};
        use horizon_world::{
            collision_context::{CollisionContext, EntityContextKind},
            collision_exclusions::Excluding,
            ground_support::{GroundState, find_supporting_block},
        };
        let acting = self.lan_acting == Some(conn);
        let guests = &self.lan.as_ref()?.hub.guests;
        let idx = guests.connection_index(conn)?;
        let guest = &guests[idx];
        if guest.is_fake()
            || !guest.placed
            || guest.dead
            || guest.sleeping
            || self.guest_current_vehicle(conn).is_some()
        {
            return None;
        }
        let entity_id = guest.entity_id as u32;
        let mut gate = horizon_client::move_gate::armed(
            &self.loop_context,
            entity_id,
            "minecraft:player",
            mover,
            delta,
        );
        if gate.skipped() {
            return Some([0.0; 3]);
        }
        let mut movement = gate.delta();
        if mover == MoverType::Piston {
            let who = if acting {
                MoveWho::Player
            } else {
                MoveWho::Guest(conn)
            };
            movement = self.limit_piston(who, movement)?;
            if movement == Vec3::ZERO {
                return Some([0.0; 3]);
            }
        }
        let guest = &self.lan.as_ref()?.hub.guests[idx];
        let motion = if acting {
            self.player.as_ref()
        } else {
            guest.motion.as_deref()
        };
        let (start, bounds, mut ground) = if acting && let Some(p) = motion {
            (p.position, p.bounds(), p.ground)
        } else {
            let [x, y, z] = guest.position;
            let mut ground = motion.map_or_else(GroundState::default, |m| m.ground);
            ground.on_ground = guest.on_ground;
            (Vec3::new(x, y, z), guest.bounds(), ground)
        };
        let spectator = guest.spectator() || motion.is_some_and(|p| p.spectator);
        let stuck = motion.map_or(Vec3::ZERO, |p| p.stuck_multiplier);
        let unstick = !spectator && stuck.length_squared() > 1.0e-7;
        let (moved, horizontal, vertical_update) = if spectator {
            ground = GroundState::default();
            (movement, false, Some((false, false)))
        } else {
            if unstick && mover != MoverType::Piston {
                movement = movement.multiply(stuck);
            }
            let step = motion
                .and_then(|m| m.attribute("minecraft:step_height").ok())
                .map_or(0.6, |v| v as f32);
            let mut entities = self.guest_vanilla_colliders().map(|(_, b)| b).collect();
            self.add_player_mod_boxes(&mut entities, entity_id, None);
            let context = CollisionContext::position(start.y)
                .with_descending(guest.sneaking)
                .with_entity_kind(EntityContextKind::Player);
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: motion.map(|m| m.powder_snow_subject()),
            };
            let mut collisions = EntityCollisions {
                blocks: Excluding {
                    world: &mut scene,
                    boxes: guest.collision_exclusions.boxes(),
                },
                entities: &entities,
                border: Some((self.border.geometry(), [start.x, start.z])),
            };
            let moved = horizon_client::move_gate::entities_resolve_with_context(
                &mut gate,
                &mut collisions,
                bounds,
                movement,
                step,
                ground.on_ground,
                context,
            )
            .ok()?;
            let vertical = movement.y != moved.y;
            let below = movement.y < 0.0 && vertical;
            let horizontal =
                (movement.x - moved.x).abs() >= 1.0e-5 || (movement.z - moved.z).abs() >= 1.0e-5;
            ground
                .set_with_movement(
                    below,
                    horizontal,
                    bounds.move_by(moved),
                    Some(moved),
                    |feet| {
                        find_supporting_block(
                            &mut collisions.blocks,
                            context,
                            start.add_vector(moved),
                            feet,
                            1_000_000,
                        )
                    },
                )
                .ok()?;
            let vertical_update = (movement.y.abs() > 0.0).then_some((vertical, below));
            (moved, horizontal, vertical_update)
        };
        let to = start.add_vector(moved);
        if !in_bounds([to.x, to.y, to.z]) {
            return None;
        }
        let update = |p: &mut horizon_client::motion::PlayerMotion| {
            p.ground = ground;
            p.collision.horizontal = horizontal;
            if let Some((vertical, below)) = vertical_update {
                p.collision.vertical = vertical;
                p.collision.below = below;
            }
            p.position = to;
            if unstick {
                p.stuck_multiplier = Vec3::ZERO;
            }
        };
        let hub = &mut self.lan.as_mut()?.hub;
        hub.guests.update(idx, |g| {
            g.on_ground = ground.on_ground;
            g.horizontal_collision = horizontal;
            if let Some((vertical, below)) = vertical_update {
                g.vertical_collision = vertical;
                g.vertical_collision_below = below;
            }
            if let Some(m) = g.motion.as_deref_mut() {
                update(m);
            }
        });
        if acting && let Some(p) = self.player.as_mut() {
            update(p);
        }
        let applied = to.subtract(start);
        let displacement = [applied.x, applied.y, applied.z];
        if applied != Vec3::ZERO {
            hub.displace_guest(idx, [to.x, to.y, to.z], displacement);
            self.entity_section_moved_id(entity_id);
            self.tell_entity_sections();
        }
        Some(displacement)
    }
    /// Moves each leash knot on the fences in `fences` `offset` blocks, with every leash tied
    /// to it. One pass over the original coordinates, so a knot landing where another fence
    /// stood is not moved twice, and the fence-to-id map is rekeyed to the new blocks.
    pub(super) fn move_knots(&mut self, fences: Vec<[i32; 3]>, offset: [i32; 3]) {
        let mut originals: Vec<[i32; 3]> = Vec::new();
        for fence in fences {
            if !originals.contains(&fence) {
                originals.push(fence);
            }
        }
        if originals.is_empty() {
            return;
        }
        let moved = |at: &mut [i32; 3]| {
            if originals.contains(at) {
                for i in 0..3 {
                    at[i] += offset[i];
                }
            }
        };
        self.resident_entities
            .knots
            .for_each_mut(|knot| moved(&mut knot.fence));
        for mob in self.mobs.iter_mut() {
            if let Some(horizon_client::mobs::leash::Holder::Knot(at)) = &mut mob.extra.leash {
                moved(at);
            }
        }
        self.boats.for_each_mut(|boat| {
            if let Some(horizon_client::mobs::leash::Holder::Knot(at)) = &mut boat.leash {
                moved(at);
            }
        });
        let mut rekeyed = Vec::new();
        for fence in &originals {
            if let Some(id) = self.knot_ids.remove(fence) {
                rekeyed.push((fence, id));
            }
        }
        let mut steps = Vec::new();
        for (fence, id) in rekeyed {
            let to = [0, 1, 2].map(|i| fence[i] + offset[i]);
            self.knot_ids.insert(to, id);
            // A summoned knot is an entity with a position of its own.
            if let Some(i) = self
                .others
                .iter()
                .position(|o| o.id == id && o.knot_check.is_some())
            {
                let from = self.others[i].position;
                let to = horizon_client::mobs::leash::knot_state(to).position;
                self.others.update(i, |o| o.position = to);
                if from != to {
                    steps.push((id, from, to));
                }
            }
        }
        for (id, from, to) in steps {
            self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        }
    }
    /// Sends the entity to `pos` in the level `dimension` (`Entity.teleport`
    /// with a portal's transition, `TeleportMotion::Keep`): the level opens if
    /// it isn't, the entity keeps its motion, a player arrives after the
    /// current tick, a vehicle takes its passengers along. In the entity's own
    /// level it is `entity_teleport_to` with the motion kept. False for what
    /// `entity_teleport_to` refuses, a dimension that isn't registered, and
    /// kinds that cannot change level here (`teleport_target_across`).
    pub(super) fn entity_teleport_to_level(
        &mut self,
        entity: EntityRef,
        dimension: &str,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        let Some(t) = self.teleport_target(entity, pos, rotation) else {
            return false;
        };
        if !Dim::exists(dimension) {
            return false;
        }
        self.teleport_to_level(t, Dim::from_id(dimension), pos, rotation)
    }
    /// A mod sends `t` to `pos` in `level` (`Entity.teleport` with a
    /// `TeleportTransition` that keeps the motion, `TeleportMotion::Keep`): in
    /// its own level when that is `level`, else as `/tp` into another level
    /// does. False for a kind that only moves within its level (armor stands,
    /// falling blocks, ...; `teleport_target_across`), a player who is not a
    /// server guest, or a transfer the game could not make. A fake player
    /// stays, and the call is true.
    pub(in crate::game) fn teleport_to_level(
        &mut self,
        t: Target,
        level: Dim,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> bool {
        if self.target_level(t) == level {
            let motion = self.transition_motion(t);
            if !self.teleport_to_relative(t, pos, rotation, [false; 3], true, false) {
                return false;
            }
            if let Some(motion) = motion {
                self.restore_transition_motion(t, motion);
            }
            return true;
        }
        // The general tree transfer stores no rotation transition. Do not
        // claim to apply a requested turn outside the same-level path.
        if matches!(t, Target::General(_)) && rotation.is_some() {
            return false;
        }
        self.teleport_across(t, level, pos, rotation, true, TeleportMotion::Keep)
            .unwrap_or(false)
    }
    /// What a teleport of `entity` to `pos` moves, when `/tp` could place it there.
    fn teleport_target(
        &self,
        entity: EntityRef,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
    ) -> Option<Target> {
        let t = self.native_entity_target(entity)?;
        if !in_bounds(pos)
            || matches!(
                t,
                Target::Frame(_) | Target::Painting(_) | Target::DragonPart(_)
            )
            || rotation.is_some_and(|r| {
                !r.iter().all(|v| v.is_finite())
                    || !matches!(
                        t,
                        Target::Player
                            | Target::Guest(_)
                            | Target::Mob(_)
                            | Target::Other(_)
                            | Target::General(_)
                    )
            })
        {
            return None;
        }
        Some(t)
    }
    /// Turns the entity to `yaw` and `pitch` in degrees (`Entity.setYRot`,
    /// `setXRot`): the pitch wraps and is clamped to -90..90. False for kinds
    /// whose rotation Horizon does not fully store, or an unavailable player.
    /// Does not teleport or dismount.
    pub(super) fn entity_set_rotation(&mut self, entity: EntityRef, yaw: f32, pitch: f32) -> bool {
        let Some(t) = self.native_entity_target(entity) else {
            return false;
        };
        if !yaw.is_finite() || !pitch.is_finite() {
            return false;
        }
        let pitch = entity_pitch(pitch);
        match t {
            Target::Player | Target::Guest(_) => {
                self.for_player(t, |g| {
                    if g.player.is_none() {
                        return false;
                    }
                    g.yaw = yaw;
                    g.pitch = pitch;
                    true
                }) == Some(true)
            }
            Target::Mob(id) => {
                let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
                    return false;
                };
                m.yaw = yaw;
                m.head_pitch = pitch;
                m.needs_sync = true;
                true
            }
            Target::General(id) => {
                let Some(super::entity::EntityHandle::General(i)) = self.native_walk_entity(id)
                else {
                    return false;
                };
                self.resident_entities.general.rows.update(i, |row| {
                    row.rotation = [yaw, pitch];
                });
                true
            }
            Target::Other(id) => {
                let Some(i) = self.others.iter().position(|o| o.id == id) else {
                    return false;
                };
                self.others.update(i, |o| {
                    o.yaw = yaw;
                    o.pitch = pitch;
                });
                true
            }
            _ => false,
        }
    }
    /// The yaw of the entity's head (`Entity.getYHeadRot`): a mob's or a
    /// player's own, zero for the kinds without a head.
    pub(super) fn entity_head_yaw(&self, entity: EntityRef) -> Option<f32> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            return Some(g.head_yaw);
        }
        match t {
            Target::Mob(id) => Some(self.mobs.iter().find(|m| m.id == id)?.head_yaw),
            Target::Stand(id) => Some(self.armor_stands.iter().find(|a| a.id == id)?.head_yaw),
            Target::Dragon(id) => Some(self.dragon.get(id)?.head_yaw),
            _ => Some(0.0),
        }
    }
    /// The yaw of a living entity's stored body (`LivingEntity.yBodyRot`), which
    /// its model turns with and its head turns against; `entity_head_yaw` reads
    /// the head. None for non-living entities or a stale handle.
    pub(super) fn entity_body_yaw(&self, entity: EntityRef) -> Option<f32> {
        let t = self.native_entity_target(entity)?;
        if let Some(g) = self.native_target_guest(t) {
            return Some(g.body_yaw);
        }
        match t {
            Target::Mob(id) => Some(self.mobs.iter().find(|m| m.id == id)?.body_yaw),
            Target::Stand(id) => Some(self.armor_stands.iter().find(|a| a.id == id)?.body_yaw),
            Target::Dragon(id) => Some(self.dragon.get(id)?.body_yaw),
            _ => None,
        }
    }
    /// Turns a mob's head to `yaw` (`Entity.setYHeadRot`); its body follows
    /// as its AI turns it. Players' heads can turn too; false for other kinds
    /// or an unavailable player.
    pub(super) fn entity_set_head_yaw(&mut self, entity: EntityRef, yaw: f32) -> bool {
        if !yaw.is_finite() {
            return false;
        }
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => match self.mobs.iter_mut().find(|m| m.id == id) {
                Some(m) => {
                    m.head_yaw = yaw;
                    m.needs_sync = true;
                    true
                }
                None => false,
            },
            Some(t @ (Target::Player | Target::Guest(_))) => {
                let conn = match t {
                    Target::Player => self.lan_acting,
                    Target::Guest(conn) => Some(conn),
                    _ => None,
                };
                conn.and_then(|conn| {
                    self.lan
                        .as_mut()?
                        .hub
                        .update_guest(conn, |g| g.head_yaw = yaw)
                })
                .is_some()
            }
            Some(Target::Stand(id)) => {
                let Some(stand) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
                    return false;
                };
                stand.head_yaw = yaw;
                true
            }
            Some(Target::Dragon(id)) => {
                let Some(dragon) = self.dragon.get_mut(id) else {
                    return false;
                };
                dragon.head_yaw = yaw;
                true
            }
            _ => false,
        }
    }
    /// Sets a living entity's stored body yaw (`LivingEntity.setYBodyRot`).
    pub(super) fn entity_set_body_yaw(
        &mut self,
        entity: EntityRef,
        yaw: f32,
    ) -> Result<bool, mod_api::LevelWriteError> {
        if !yaw.is_finite() || !self.is_logical_server() {
            return Ok(false);
        }
        match self.native_entity_target(entity) {
            Some(Target::Mob(id)) => {
                let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
                    return Ok(false);
                };
                if matches!(
                    m.species(),
                    horizon_client::mobs::Species::Silverfish
                        | horizon_client::mobs::Species::Endermite
                ) {
                    m.yaw = yaw;
                }
                m.body_yaw = yaw;
                Ok(true)
            }
            Some(t @ (Target::Player | Target::Guest(_))) => {
                let conn = match t {
                    Target::Player => self.lan_acting,
                    Target::Guest(conn) => Some(conn),
                    _ => None,
                };
                Ok(conn
                    .and_then(|conn| {
                        self.lan
                            .as_mut()?
                            .hub
                            .update_guest(conn, |g| g.body_yaw = yaw)
                    })
                    .is_some())
            }
            Some(Target::Stand(id)) => {
                let Some(stand) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
                    return Ok(false);
                };
                stand.set_body_yaw(yaw);
                Ok(true)
            }
            Some(Target::Dragon(id)) => {
                let Some(dragon) = self.dragon.get_mut(id) else {
                    return Ok(false);
                };
                dragon.body_yaw = yaw;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    /// The horizontal direction the entity faces (`Entity.getDirection`):
    /// `north`, `south`, `east` or `west`.
    pub(super) fn entity_direction(&self, entity: EntityRef) -> Option<&'static str> {
        let t = self.native_entity_target(entity)?;
        Some(facing(self.target_rotation(t)[0]))
    }
    /// The entity's width and height (`Entity.getBbWidth`, `getBbHeight`):
    /// its box's, so a baby's or a scaled entity's own.
    pub(super) fn entity_dimensions(&self, entity: EntityRef) -> Option<[f64; 2]> {
        let [min, max] = self.entity_bounding_box(entity)?;
        Some([max[0] - min[0], max[1] - min[1]])
    }
    /// Adds `delta` to the entity's velocity (`Entity.push`,
    /// `addDeltaMovement`). False for an unavailable player, an entity
    /// Horizon doesn't simulate, or a value that isn't finite.
    pub(super) fn entity_push(&mut self, entity: EntityRef, delta: [f64; 3]) -> bool {
        if !delta.iter().all(|v| v.is_finite()) {
            return false;
        }
        let Some(target) = self.native_entity_target(entity) else {
            return false;
        };
        if matches!(target, Target::Player | Target::Guest(_)) {
            return self.native_player_motion(target, |v| {
                Vec3::new(v.x + delta[0], v.y + delta[1], v.z + delta[2])
            });
        }
        let Some(h) = self.native_walk_entity(entity.id()) else {
            return false;
        };
        let [x, y, z] = delta;
        with_entity_mut!(self, h, e => {
            let v = e.velocity_mut();
            *v = Vec3::new(v.x + x, v.y + y, v.z + z);
        });
        if let EntityHandle::Mob(i) = h {
            self.mobs[i].needs_sync = true;
        }
        true
    }
    /// Sets a server player's velocity and tells their client
    /// (`ClientboundSetEntityMotionPacket` about themselves, as Paper's
    /// `Player.setVelocity`). False for a stale or unavailable player, an
    /// entity that is not a player, or a value that isn't finite.
    pub(super) fn player_set_velocity(&mut self, player: PlayerRef, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        match self.native_entity_target(player.entity()) {
            Some(target @ (Target::Player | Target::Guest(_))) => {
                let [x, y, z] = velocity;
                self.native_player_motion(target, |_| Vec3::new(x, y, z))
            }
            _ => false,
        }
    }
    /// Sets a server player's or guest's sneaking (the shift-key state the crouching pose
    /// follows), as Paper's `Player#setSneaking`. False for a stale or unavailable player and
    /// for an entity that is not a player.
    pub(super) fn player_set_sneaking(&mut self, player: PlayerRef, sneaking: bool) -> bool {
        match self.native_entity_target(player.entity()) {
            Some(Target::Player) => {
                let set = self.player.as_mut().is_some_and(|motion| {
                    motion.shift_key_down = sneaking;
                    true
                });
                // The acting guest's record is what other players' flags and the guest's own
                // tick read, so it moves with the swapped-in body.
                if set
                    && let Some(conn) = self.lan_acting
                    && let Some(host) = self.lan.as_mut()
                {
                    let _ = host
                        .hub
                        .update_guest(conn, |guest| guest.sneaking = sneaking);
                }
                set
            }
            // A guest's ticking and packet sync read `Guest.sneaking`, so write that and the
            // body projection (`motion.shift_key_down`) together.
            Some(Target::Guest(conn)) => self
                .lan
                .as_mut()
                .and_then(|host| {
                    host.hub.update_guest(conn, |guest| {
                        let motion = guest.motion.as_deref_mut()?;
                        motion.shift_key_down = sneaking;
                        guest.sneaking = sneaking;
                        Some(())
                    })
                })
                .flatten()
                .is_some(),
            _ => false,
        }
    }
    /// Changes a player's velocity with `change` and sends their client the
    /// result: the acting player's record (`Target::Player`) or a guest's.
    pub(super) fn native_player_motion(
        &mut self,
        target: Target,
        change: impl FnOnce(Vec3) -> Vec3,
    ) -> bool {
        let conn = match target {
            Target::Player => self.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        let Some(conn) = conn else {
            return false;
        };
        let Some(host) = self.lan.as_mut() else {
            return false;
        };
        host.hub
            .update_guest(conn, |g| {
                let motion = if matches!(target, Target::Player) {
                    self.player.as_mut()
                } else {
                    g.motion.as_deref_mut()
                };
                let Some(motion) = motion else {
                    return false;
                };
                motion.velocity = change(motion.velocity);
                let v = motion.velocity;
                g.send(
                    &horizon_protocol::packets::play::Clientbound::SetEntityMotion(
                        horizon_protocol::packets::play::SetEntityMotion {
                            id: g.entity_id,
                            velocity: [v.x, v.y, v.z],
                        },
                    ),
                );
                true
            })
            .unwrap_or(false)
    }
}

/// The blocks `mob` remembers, moved `offset` with it: its home, claimed bed and meeting bell, a
/// copper golem's opened chest, the jukebox it dances to, the repellent it shuns, a bee's hive and
/// flower, the bed a villager lies in and an allay's jukebox. A villager's brain (and the
/// memories saved for a brain not yet built) move too, TTLs kept: its tick mirrors them back
/// onto the fields above, so moving only those would revert next tick.
fn shift_remembered(mob: &mut horizon_client::mobs::Mob, offset: [i32; 3]) {
    fn shift(pos: &mut [i32; 3], offset: [i32; 3]) {
        for i in 0..3 {
            pos[i] += offset[i];
        }
    }
    fn moved(pos: &mut Option<[i32; 3]>, offset: [i32; 3]) {
        if let Some(pos) = pos {
            shift(pos, offset);
        }
    }
    // The restriction centre (`Mob.homePosition`, radius kept, cleared home kept cleared).
    let radius = mob.ai.home.map_or(-1, |(_, r)| r);
    let home = mob.ai.home_position();
    mob.ai
        .restore_home([0, 1, 2].map(|i| home[i] + offset[i]), radius);
    let extra = &mut mob.extra;
    for pos in [
        &mut extra.home,
        &mut extra.opened_chest,
        &mut extra.bed,
        &mut extra.meeting,
        &mut extra.party_jukebox,
        &mut extra.repellent,
    ] {
        moved(pos, offset);
    }
    for pos in &mut extra.positions {
        shift(pos, offset);
    }
    if let Some(bee) = extra.bee.as_mut() {
        moved(&mut bee.hive, offset);
        moved(&mut bee.flower, offset);
    }
    if let Some(villager) = extra.villager.as_mut() {
        moved(&mut villager.sleeping_pos, offset);
        if let Some(brain) = villager.brain.as_mut() {
            shift_memories(&mut brain.mem, offset);
        }
        if let Some(saved) = villager.saved_memories.as_mut() {
            shift_memories(saved, offset);
        }
    }
    if let Some(allay) = extra.allay.as_mut() {
        moved(&mut allay.jukebox, offset);
    }
}

/// A villager brain's remembered blocks, moved `offset` (TTLs untouched, via `get_mut`); its
/// path is given up, as the mob's navigation is.
fn shift_memories(mem: &mut horizon_client::mobs::villager_brain::Memories, offset: [i32; 3]) {
    use horizon_client::mobs::villager_brain::Tracker;
    fn shift(pos: &mut [i32; 3], offset: [i32; 3]) {
        for i in 0..3 {
            pos[i] += offset[i];
        }
    }
    for slot in [
        &mut mem.home,
        &mut mem.job_site,
        &mut mem.potential_job_site,
        &mut mem.meeting_point,
        &mut mem.nearest_bed,
        &mut mem.hiding_place,
    ] {
        if let Some(pos) = slot.get_mut() {
            shift(pos, offset);
        }
    }
    for slot in [&mut mem.secondary_job_site, &mut mem.doors_to_close] {
        if let Some(list) = slot.get_mut() {
            for pos in list.iter_mut() {
                shift(pos, offset);
            }
        }
    }
    if let Some(walk) = mem.walk_target.get_mut()
        && let Tracker::Block(pos) = &mut walk.target
    {
        shift(pos, offset);
    }
    if let Some(Tracker::Block(pos)) = mem.look_target.get_mut() {
        shift(pos, offset);
    }
    mem.path.clear();
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn physical_move_adds_to_outstanding_player_walk_and_stops_at_a_wall() {
        use super::super::native_entity_refs::tests::with_client_game;
        use horizon_client::{lan::guest::InboxItem, save::WorldPreset, title::WorldOptions};
        use horizon_protocol::packets::{Empty, configuration::CustomPayload, play};
        use std::time::{Duration, Instant};

        fn near(actual: [f64; 3], expected: [f64; 3]) {
            for (actual, expected) in actual.into_iter().zip(expected) {
                assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("physical_move");

        with_client_game(|client| {
            client.settings.render_distance = 2;
            client.settings.simulation_distance = 2;
            client
                .open_integrated(
                    world.to_str().unwrap(),
                    Some("Physical movement"),
                    Some(1),
                    true,
                    Some(&WorldOptions {
                        world_type: WorldPreset::Flat,
                        ..Default::default()
                    }),
                )
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            while !client.remote.as_ref().is_some_and(|r| r.joined) {
                client.poll_remote().unwrap();
                assert!(Instant::now() < deadline, "client join");
                std::thread::yield_now();
            }
            client.send(play::Serverbound::PlayerLoaded(Empty));
            let integrated = client.integrated.as_ref().unwrap();
            integrated
                .call(|server| {
                    server.set_allow_commands(true);
                    assert!(server.run_command("forceload add 0 0"));
                })
                .unwrap();
            while !integrated
                .call(|server| server.world.chunks.contains_key(&(0, 0)))
                .unwrap()
            {
                assert!(
                    Instant::now() < deadline,
                    "server loaded the fixture's chunk"
                );
                std::thread::yield_now();
            }
            let (conn, id) = client
                .integrated
                .as_ref()
                .unwrap()
                .call(|server| {
                    let g = &server.lan.as_ref().unwrap().hub.guests[0];
                    let conn = g.conn;
                    let id = g.entity_id as u32;
                    assert!(server.run_command("fill 0 99 0 8 99 7 stone"));
                    assert!(
                        server
                            .run_command("fill 3 100 0 5 100 7 minecraft:stone_slab[type=bottom]")
                    );
                    assert!(server.run_command("fill 6 100 0 6 103 7 stone"));
                    let entity = server.entity(id).unwrap();
                    assert!(entity.teleport_to(server, [1.5, 100.0, 1.5], None));
                    (conn, id)
                })
                .unwrap();
            while !client
                .player
                .as_ref()
                .is_some_and(|p| p.position == Vec3::new(1.5, 100.0, 1.5))
                || !client
                    .integrated
                    .as_ref()
                    .unwrap()
                    .call(move |server| {
                        let g = server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                        g.next_player_displacement().is_some()
                    })
                    .unwrap()
            {
                client.poll_remote().unwrap();
                assert!(Instant::now() < deadline, "client ready for displacement");
                std::thread::yield_now();
            }

            // The client walked on +Z and turned before either +X translation reached it.
            // Hold that pre-displacement packet on the hub so the race is deterministic.
            let own_velocity = Vec3::new(0.0, 0.0, 0.14);
            let player = client.player.as_mut().unwrap();
            player.position.z += 0.25;
            player.velocity = own_velocity;
            (client.yaw, client.pitch) = (-24.0, 19.0);
            client
                .integrated
                .as_ref()
                .unwrap()
                .call(move |server| {
                    let entity = server.entity(id).unwrap();
                    let host: &mut dyn mod_api::ServerHost = server;
                    assert!(entity.move_self(host, [1.0, 0.0, 0.0]));
                    near(entity.position(host).unwrap(), [2.5, 100.0, 1.5]);
                    assert!(entity.move_self(host, [1.0, 0.0, 0.0]));
                    near(entity.position(host).unwrap(), [3.5, 100.5, 1.5]);
                    assert_eq!(entity.on_ground(host), Some(true));
                    server.lan.as_mut().unwrap().hub.update_guest(conn, |g| {
                        // Sequence 2 cannot acknowledge sequence 1 or remove its translation.
                        g.inbox.push_back(InboxItem::Packet(
                            play::Serverbound::CustomPayload(CustomPayload {
                                channel: super::player_displacement::CHANNEL.into(),
                                data: 2_u64.to_be_bytes().to_vec(),
                            }),
                            None,
                        ));
                        g.inbox.push_back(InboxItem::Packet(
                            play::Serverbound::MovePlayerPosRot(play::MovePlayerPosRot {
                                x: 1.5,
                                y: 100.0,
                                z: 1.75,
                                yaw: -24.0,
                                pitch: 19.0,
                                flags: 1,
                            }),
                            None,
                        ));
                        g.inbox.push_back(InboxItem::Packet(
                            play::Serverbound::ClientTickEnd(Empty),
                            None,
                        ));
                    });
                    server.tick_lan_packets();
                    let g = server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    near(g.position, [3.5, 100.5, 1.75]);
                    assert_eq!((g.yaw, g.pitch), (-24.0, 19.0));
                    assert!(g.awaiting_teleport.is_none());
                })
                .unwrap();

            while !client.player.as_ref().is_some_and(|p| p.position.x >= 3.5) {
                client.poll_remote().unwrap();
                assert!(
                    Instant::now() < deadline,
                    "client received both translations"
                );
                std::thread::yield_now();
            }
            let player = client.player.as_ref().unwrap();
            near(player.position.components(), [3.5, 100.5, 1.75]);
            assert_eq!(player.velocity, own_velocity);
            assert_eq!((client.yaw, client.pitch), (-24.0, 19.0));
            assert!(player.ground.on_ground);

            // The client's real acknowledgement is sent before this new-frame walking report.
            // Its already translated X/Y must not acquire another copy of either move.
            client.player.as_mut().unwrap().position.z = 2.0;
            client.send(play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                x: 3.5,
                y: 100.5,
                z: 2.0,
                flags: 1,
            }));
            client.send(play::Serverbound::ClientTickEnd(Empty));
            while !client
                .integrated
                .as_ref()
                .unwrap()
                .call(move |server| {
                    let g = server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    assert!(g.awaiting_teleport.is_none());
                    g.position == [3.5, 100.5, 2.0]
                })
                .unwrap()
            {
                assert!(Instant::now() < deadline, "new-frame walk accepted");
                std::thread::yield_now();
            }

            // This time the player's own predicted walk is towards the wall. Its old
            // report cannot be translated all the way; neither body may pass the wall.
            client.player.as_mut().unwrap().position.x += 0.25;
            (client.yaw, client.pitch) = (-48.0, 22.0);
            client
                .integrated
                .as_ref()
                .unwrap()
                .call(move |server| {
                    let entity = server.entity(id).unwrap();
                    assert!(entity.move_self(server, [4.0, 0.0, 0.0]));
                    near(entity.position(server).unwrap(), [5.7, 100.5, 2.0]);
                    assert!(entity.move_self(server, [1.0, 0.0, 0.0]));
                    near(entity.position(server).unwrap(), [5.7, 100.5, 2.0]);
                    server.lan.as_mut().unwrap().hub.update_guest(conn, |g| {
                        g.inbox.push_back(InboxItem::Packet(
                            play::Serverbound::MovePlayerPosRot(play::MovePlayerPosRot {
                                x: 3.75,
                                y: 100.5,
                                z: 2.0,
                                yaw: -48.0,
                                pitch: 22.0,
                                flags: 1,
                            }),
                            None,
                        ));
                    });
                    server.tick_lan_packets();
                    let g = server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    near(g.position, [5.7, 100.5, 2.0]);
                    assert_eq!((g.yaw, g.pitch), (-48.0, 22.0));
                    assert!(g.awaiting_teleport.is_none());

                    let kind = server
                        .res
                        .mob_types()
                        .get("minecraft:zombie")
                        .unwrap()
                        .clone();
                    let mob_id = server.take_entity_id();
                    let mut mob = horizon_client::mobs::Mob::new(
                        mob_id,
                        kind,
                        Vec3::new(1.5, 100.0, 3.5),
                        90.0,
                    );
                    mob.on_ground = true;
                    mob.no_ai = true;
                    server.mobs.push(mob);
                    let mob = server.entity(mob_id).unwrap();
                    assert!(mob.move_self(server, [2.0, 0.0, 0.0]));
                    near(mob.position(server).unwrap(), [3.5, 100.5, 3.5]);
                    assert_eq!(mob.on_ground(server), Some(true));
                    assert_eq!(mob.rotation(server).unwrap()[0], 90.0);
                    assert!(mob.push(server, [0.4, 0.0, 0.2]));
                    assert!(mob.move_self(server, [4.0, 0.0, 0.0]));
                    near(mob.velocity(server).unwrap(), [0.0, 0.0, 0.2]);

                    // A cobweb scales just the first move and spends the body's speed.
                    let mut stand = horizon_client::entities::ArmorStand::new(
                        server.take_entity_id(),
                        Vec3::new(1.5, 101.0, 5.5),
                        0.0,
                    );
                    stand.stuck = Vec3::new(0.25, 0.05, 0.25);
                    stand.velocity = Vec3::new(0.2, -0.5, 0.1);
                    let stand_id = stand.id;
                    server.armor_stands.push(stand);
                    let stand = server.entity(stand_id).unwrap();
                    assert!(stand.move_self(server, [2.0, 0.0, 0.0]));
                    near(stand.position(server).unwrap(), [2.0, 101.0, 5.5]);
                    near(stand.velocity(server).unwrap(), [0.0; 3]);
                    assert!(stand.move_self(server, [2.0, 0.0, 0.0]));
                    near(stand.position(server).unwrap(), [4.0, 101.0, 5.5]);
                    assert!(!mob.move_self(server, [f64::NAN, 0.0, 0.0]));
                    let handle = server.native_walk_entity(mob_id).unwrap();
                    server.discard_entity(handle);
                    assert!(!mob.move_self(server, [1.0, 0.0, 0.0]));
                })
                .unwrap();
            while !client.player.as_ref().is_some_and(|p| p.position.x > 5.0) {
                client.poll_remote().unwrap();
                assert!(
                    Instant::now() < deadline,
                    "client received wall-clipped translation"
                );
                std::thread::yield_now();
            }
            near(
                client.player.as_ref().unwrap().position.components(),
                [5.7, 100.5, 2.0],
            );
            assert_eq!((client.yaw, client.pitch), (-48.0, 22.0));
        });
    }

    fn painting() -> horizon_client::entities::Painting {
        horizon_client::entities::Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 15,
            pos: [0, 64, 0],
            facing: 0,
            variant: "minecraft:kebab".into(),
            width: 1,
            height: 1,
            check_interval: 0,
            size_answer: None,
        }
    }

    #[test]
    #[ignore = "daily"]
    fn moves_and_pushes_a_live_mob() {
        with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(12, kind, Vec3::ZERO, 0.0);
            mob.ai.nav.path = Some(horizon_client::mobs::path::Path {
                nodes: Vec::new(),
                next: 0,
                target: [1, 64, 1],
                dist_to_target: 0.0,
                reached: true,
            });
            mob.extra.mount = Some(42);
            mob.extra.passenger = true;
            mob.fall_distance = 5.0;
            mob.velocity.y = -2.0;
            game.mobs.push(mob);
            let entity = game.entity(12).unwrap();
            assert!(entity.teleport_to(game, [5.0, 70.0, -3.0], Some([90.0, 120.0])));
            let mob = &game.mobs[0];
            assert!(mob.ai.nav.path.is_none());
            assert!(mob.extra.mount.is_none());
            assert!(!mob.extra.passenger);
            assert_eq!(mob.fall_distance, 5.0);
            assert_eq!(mob.velocity.y, 0.0);
            assert_eq!(entity.position(game), Some([5.0, 70.0, -3.0]));
            assert_eq!(entity.rotation(game), Some([90.0, 90.0]));
            assert_eq!(entity.head_yaw(game), Some(90.0));
            game.mobs[0].body_yaw = 33.0;
            assert_eq!(entity.body_yaw(game), Some(33.0));
            assert_eq!(entity.head_yaw(game), Some(90.0));
            let before = entity.velocity(game).unwrap();
            assert!(entity.set_rotation(game, 15.0, 360.0));
            assert_eq!(entity.rotation(game), Some([15.0, 0.0]));
            assert_eq!(entity.head_yaw(game), Some(90.0));
            assert_eq!(entity.position(game), Some([5.0, 70.0, -3.0]));
            assert_eq!(entity.velocity(game), Some(before));
            assert!(entity.teleport_to(game, [5.0, 70.0, -3.0], Some([0.0, 450.0])));
            assert_eq!(entity.rotation(game), Some([0.0, 90.0]));
            assert!(entity.push(game, [1.0, 2.0, -1.0]));
            assert_eq!(
                entity.velocity(game),
                Some([before[0] + 1.0, before[1] + 2.0, before[2] - 1.0])
            );
            assert!(!entity.teleport_to(game, [f64::NAN, 0.0, 0.0], None));
            assert!(!entity.push(game, [0.0, f64::INFINITY, 0.0]));
            game.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    13,
                    Vec3::ZERO,
                    0.0,
                ));
            let stand = game.entity(13).unwrap();
            assert!(!stand.set_rotation(game, 30.0, 10.0));
            game.others.push(super::super::commands::OtherEntity {
                attachment_lifetime: Default::default(),
                knot_check: None,
                eye: None,
                join: Default::default(),
                item_transformation: None,
                interaction: None,
                id: 14,
                kind: "minecraft:marker".into(),
                position: Vec3::ZERO,
                yaw: 60.0,
                pitch: 0.0,
            });
            let marker = game.entity(14).unwrap();
            assert_eq!(marker.head_yaw(game), Some(0.0));
            assert!(!marker.set_head_yaw(game, 10.0));
            game.paintings.push(painting());
            let painting = game.entity(15).unwrap();
            assert!(!painting.teleport_to(game, [1.0, 64.0, 0.0], None));
            assert!(!painting.set_rotation(game, 30.0, 10.0));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_move_by_takes_the_riders_the_leash_knot_and_what_the_mob_remembers() {
        use horizon_client::mobs::leash::Holder;

        with_game(|game| {
            let kind =
                |game: &super::Game<'_>, id: &str| game.res.mob_types().get(id).unwrap().clone();
            let mut horse = Mob::new(
                20,
                kind(game, "minecraft:horse"),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            horse.extra.home = Some([2, 64, 2]);
            horse.extra.leash = Some(Holder::Knot([3, 64, 3]));
            let mut rider = Mob::new(
                21,
                kind(game, "minecraft:zombie"),
                Vec3::new(0.5, 65.0, 0.5),
                0.0,
            );
            rider.extra.mount = Some(20);
            rider.extra.passenger = true;
            game.mobs.push(horse);
            game.mobs.push(rider);
            let horse = game.entity(20).unwrap();
            let rider = game.entity(21).unwrap();

            assert!(
                !game.entity_move_by(rider, [16, 0, 0]),
                "a rider moves with its vehicle"
            );
            assert!(game.entity_move_by(horse, [16, 0, -32]));
            assert_eq!(horse.position(game), Some([16.5, 64.0, -31.5]));
            let horse = game.mobs.iter().find(|m| m.id == 20).unwrap();
            assert_eq!(horse.extra.home, Some([18, 64, -30]));
            assert!(matches!(
                horse.extra.leash,
                Some(Holder::Knot([19, 64, -29]))
            ));
            let rider = game.mobs.iter().find(|m| m.id == 21).unwrap();
            assert_eq!(rider.extra.mount, Some(20));
            assert!(game.entity_move_by(game.entity(20).unwrap(), [0, 0, 0]));
            assert!(!game.entity_move_by(game.entity(20).unwrap(), [40_000_000, 0, 0]));

            // A villager's brain memories move with it (TTLs kept), so its next brain tick
            // does not mirror the old bed, job site and meeting point back.
            let mut villager = Mob::new(
                22,
                kind(game, "minecraft:villager"),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            villager.extra.villager = Some(Box::default());
            villager.extra.home = Some([1, 64, 1]);
            villager.extra.bed = Some([2, 64, 2]);
            villager.extra.meeting = Some([3, 64, 3]);
            horizon_client::mobs::villager_brain::init(&mut villager, 0, 0, 1);
            villager
                .extra
                .villager
                .as_mut()
                .unwrap()
                .brain
                .as_mut()
                .unwrap()
                .mem
                .potential_job_site
                .set_ttl([4, 64, 4], 9);
            game.mobs.push(villager);
            assert!(game.entity_move_by(game.entity(22).unwrap(), [16, 0, 0]));
            let villager = game.mobs.iter().find(|m| m.id == 22).unwrap();
            assert_eq!(villager.extra.home, Some([17, 64, 1]));
            assert_eq!(villager.extra.bed, Some([18, 64, 2]));
            assert_eq!(villager.extra.meeting, Some([19, 64, 3]));
            let mem = &villager
                .extra
                .villager
                .as_ref()
                .unwrap()
                .brain
                .as_ref()
                .unwrap()
                .mem;
            assert_eq!(mem.job_site.value(), Some([17, 64, 1]));
            assert_eq!(mem.home.value(), Some([18, 64, 2]));
            assert_eq!(mem.meeting_point.value(), Some([19, 64, 3]));
            assert_eq!(mem.potential_job_site.value(), Some([20, 64, 4]));
            assert_eq!(mem.potential_job_site.ttl(), 9);
        });
    }

    type Crossings = std::sync::Arc<std::sync::Mutex<Vec<(u32, [i32; 3], [i32; 3])>>>;
    struct SectionListener(Crossings);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SectionListener {
        fn entity_entering_section(
            &self,
            _: mod_api::HostSide<'_>,
            event: &mut mod_api::EntityEnteringSectionEvent,
        ) {
            let crossing = (event.entity.id(), event.old_section, event.new_section);
            self.0.lock().unwrap().push(crossing);
        }
    }

    /// Moving a mob and then its summoned knot by the same offset moves the lead once.
    #[test]
    #[ignore = "daily"]
    fn a_summoned_knot_moves_once_with_its_mob() {
        use horizon_client::mobs::leash::{Holder, knot_state};

        with_game(|game| {
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut pig = Mob::new(20, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            pig.extra.leash = Some(Holder::Knot([3, 64, 3]));
            game.mobs.push(pig);
            game.others.push(super::super::commands::OtherEntity {
                attachment_lifetime: Default::default(),
                knot_check: Some(0),
                eye: None,
                join: Default::default(),
                item_transformation: None,
                interaction: None,
                id: 21,
                kind: "minecraft:leash_knot".into(),
                position: knot_state([3, 64, 3]).position,
                yaw: 0.0,
                pitch: 0.0,
            });
            game.tie_knot([3, 64, 3]);
            let crossings = Crossings::default();
            let listener = SectionListener(crossings.clone());
            let mods = vec![mod_api::ModEntry::new("sections", Box::new(listener))];
            mod_platform::testing::with_mods(mods.into(), || {
                assert!(game.entity_move_by(game.entity(20).unwrap(), [16, 0, 0]));
                assert!(!game.entity_move_by(game.entity(21).unwrap(), [16, 0, 0]));
            });
            let mut crossings = crossings.lock().unwrap().clone();
            crossings.sort_unstable();
            assert_eq!(
                crossings,
                [(20, [0, 4, 0], [1, 4, 0]), (21, [0, 4, 0], [1, 4, 0])]
            );
            let pig = game.mobs.iter().find(|m| m.id == 20).unwrap();
            assert_eq!(pig.extra.leash, Some(Holder::Knot([19, 64, 3])));
            let knot = game.others.iter().find(|o| o.id == 21).unwrap();
            assert_eq!([knot.position.x, knot.position.z], [19.5, 3.5]);
        });
    }

    #[test]
    fn a_yaw_faces_vanillas_direction() {
        assert_eq!(super::facing(0.0), "south");
        assert_eq!(super::facing(90.0), "west");
        assert_eq!(super::facing(180.0), "north");
        assert_eq!(super::facing(-90.0), "east");
        assert_eq!(super::facing(-45.0), "south");
        assert_eq!(super::facing(-46.0), "east");
        assert_eq!(super::facing(720.0 + 170.0), "north");
    }

    #[test]
    fn positions_stay_inside_the_worlds_bounds() {
        assert!(super::in_bounds([29_999_999.0, -64.0, 0.0]));
        assert!(super::in_bounds([
            -30_000_000.0,
            -20_000_000.0,
            -30_000_000.0
        ]));
        assert!(!super::in_bounds([30_000_000.0, 64.0, 0.0]));
        assert!(!super::in_bounds([0.0, 20_000_001.0, 0.0]));
        assert!(!super::in_bounds([f64::NAN, 64.0, 0.0]));
    }
    /// Independent vanilla outcomes for spawn bounds and the yaw-to-direction conversion.
    #[test]
    fn move_boundaries_match_vanilla() {
        use serde_json::Value;
        let cases = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/native_entity_moves.jsonl"
        ));
        let expected = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/native_entity_moves_expected.jsonl"
        ));
        let rows = |text: &str| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let (cases, expected) = (rows(cases), rows(expected));
        assert_eq!(cases.len(), expected.len());
        assert!(cases.len() >= 20);
        for (input, expected) in cases.iter().zip(&expected) {
            assert_eq!(input["name"], expected["name"]);
            let pos = std::array::from_fn(|i| input["pos"][i].as_f64().unwrap());
            let yaw = input["yaw"].as_f64().unwrap() as f32;
            assert_eq!(
                super::in_bounds(pos),
                expected["spawnable"].as_bool().unwrap(),
                "{}",
                input["name"]
            );
            assert_eq!(
                super::facing(yaw),
                expected["direction"].as_str().unwrap(),
                "{}",
                input["name"]
            );
        }
    }

    fn place_wall(game: &mut crate::game::Game<'_>) -> horizon_world::registry::BlockStateId {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for y in 64..67 {
            game.world.set(2, y, 0, stone).unwrap();
        }
        stone
    }

    #[test]
    #[ignore = "daily"]
    fn entity_displace_moves_entities_with_collision_no_physics_and_piston_limit() {
        use horizon_client::entities::{ArmorStand, Painting};
        use mod_api::MoveCause;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            place_wall(game);

            // Armor stand at x=0.5 (width 0.5 -> half-width 0.25): wall at x=2 stops it at x=1.75 (moved 1.25).
            let mut stand = ArmorStand::new(30, Vec3::new(0.5, 64.0, 0.5), 0.0);
            stand.velocity = Vec3::new(0.3, 0.0, -0.2);
            game.armor_stands.push(stand);
            let stand_ref = game.entity(30).unwrap();
            let moved = stand_ref
                .displace(game, [3.0, 0.0, 0.0], MoveCause::SelfMovement)
                .expect("collided displace");
            assert!((moved[0] - 1.25).abs() < 1e-6, "moved={moved:?}");
            assert!((game.armor_stands[0].position.x - 1.75).abs() < 1e-6);
            // Velocity stays untouched even on a blocked move.
            assert_eq!(game.armor_stands[0].velocity, Vec3::new(0.3, 0.0, -0.2));
            game.armor_stands[0].stuck = Vec3::new(0.25, 0.05, 0.25);
            assert_eq!(
                stand_ref.displace(game, [-1.0, 0.0, 0.0], MoveCause::SelfMovement),
                Some([-0.25, 0.0, 0.0])
            );
            assert_eq!(game.armor_stands[0].stuck, Vec3::ZERO);
            assert_eq!(game.armor_stands[0].velocity, Vec3::new(0.3, 0.0, -0.2));

            // Marker armor stand has noPhysics and passes through the wall.
            let mut marker = ArmorStand::new(31, Vec3::new(0.5, 64.0, 0.5), 0.0);
            marker.marker = true;
            marker.on_ground = true;
            game.armor_stands.push(marker);
            let marker_ref = game.entity(31).unwrap();
            let moved = marker_ref
                .displace(game, [3.0, 0.0, 0.0], MoveCause::SelfMovement)
                .expect("noPhysics displace");
            assert_eq!(moved, [3.0, 0.0, 0.0]);
            assert!((game.armor_stands[1].position.x - 3.5).abs() < 1e-6);
            assert_eq!(marker_ref.on_ground(game), Some(false));
            // No physics skips the wall, not the per-axis, per-tick piston limit.
            let first = marker_ref
                .displace(game, [-0.4, 0.0, 0.0], MoveCause::Piston)
                .unwrap();
            let second = marker_ref
                .displace(game, [-1.0, 0.0, 0.0], MoveCause::Piston)
                .unwrap();
            assert!((first[0] + 0.4).abs() < 1e-6);
            assert!((second[0] + 0.11).abs() < 1e-6);
            game.world.game_time += 1;
            let next = marker_ref
                .displace(game, [-1.0, 0.0, 0.0], MoveCause::Piston)
                .unwrap();
            assert!((next[0] + 0.51).abs() < 1e-6);

            // Piston per-tick limit (0.51 per axis) carries across two calls in the same tick for a mob.
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(32, kind, Vec3::new(10.0, 64.0, 10.0), 0.0));
            let mob_ref = game.entity(32).unwrap();
            let first = mob_ref
                .displace(game, [0.4, 0.0, 0.0], MoveCause::Piston)
                .expect("first piston move");
            let second = mob_ref
                .displace(game, [0.4, 0.0, 0.0], MoveCause::Piston)
                .expect("second piston move");
            assert!((first[0] - 0.4).abs() < 1e-6, "first={first:?}");
            assert!((second[0] - 0.11).abs() < 1e-6, "second={second:?}");

            let kind = game
                .res
                .mob_types()
                .get("minecraft:shulker")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(34, kind, Vec3::new(7.5, 64.0, 7.5), 0.0));
            let shulker = game.entity(34).unwrap();
            assert_eq!(
                shulker.displace(game, [0.1, 0.0, 0.0], MoveCause::SelfMovement),
                Some([0.0; 3])
            );

            use horizon_gameplay::boats::Boat;
            for (id, x) in [(35, 3.0), (36, 7.0)] {
                game.boats
                    .push(Boat::new(id, "oak".into(), Vec3::new(x, 64.0, 3.0), 0.0));
            }
            let boat = game.entity(35).unwrap();
            // The hulls are 1.375 blocks wide and start four blocks apart.
            assert_eq!(
                boat.displace(game, [5.0, 0.0, 0.0], MoveCause::SelfMovement),
                Some([2.625, 0.0, 0.0])
            );
            game.mobs[0].extra.mount = Some(35);
            for riding in [mob_ref, boat] {
                assert_eq!(
                    riding.displace(game, [0.0, 1.0, 0.0], MoveCause::SelfMovement),
                    None
                );
            }

            use horizon_client::projectiles::{Projectile, ProjectileKind};
            let mut arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(8.0, 65.0, 12.0),
                None,
            );
            arrow.id = 37;
            arrow.stuck = true;
            arrow.arrow.as_mut().unwrap().in_ground = true;
            arrow.velocity = Vec3::new(0.25, 0.0, 0.0);
            game.creatures.projectiles.push(arrow);
            let arrow_ref = game.entity(37).unwrap();
            assert_eq!(
                arrow_ref.displace(game, [0.0, 1.0, 0.0], MoveCause::SelfMovement),
                Some([0.0, 1.0, 0.0])
            );
            assert_eq!(
                game.creatures.projectiles[0].velocity,
                Vec3::new(0.25, 0.0, 0.0)
            );

            // Refusals: non-finite, >64 blocks, hanging entity, stale handle.
            assert_eq!(
                mob_ref.displace(game, [f64::NAN, 0.0, 0.0], MoveCause::SelfMovement),
                None
            );
            assert_eq!(
                mob_ref.displace(game, [65.0, 0.0, 0.0], MoveCause::SelfMovement),
                None
            );
            game.paintings.push(Painting {
                id: 33,
                pos: [0, 64, 5],
                ..painting()
            });
            let painting_ref = game.entity(33).unwrap();
            assert_eq!(
                painting_ref.displace(game, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                None
            );
            let stale =
                mod_api::EntityRef::new(mod_api::WorldEpoch::new(mob_ref.epoch().get() + 1), 32);
            assert_eq!(
                stale.displace(game, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                None
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_displace_moves_a_connected_player_as_a_relative_teleport() {
        use super::super::native_guest_turn_tests::with_guests;
        use horizon_protocol::packets::play::{self, Clientbound as C};
        use mod_api::MoveCause;

        with_guests(|game| {
            // Attach a receiver on guest 12 so we can inspect the sent PlayerPosition packet.
            let (tx, rx) = std::sync::mpsc::channel();
            {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                let idx = hub.guests.iter().position(|g| g.conn == 12).unwrap();
                hub.guests.update(idx, |g| {
                    g.sender = horizon_client::lan::PlayerSender::new(
                        tx,
                        std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    );
                    g.position = [0.5, 64.0, 0.5];
                });
            }
            // Wall at x=2 stops a player (width 0.6 -> half 0.3) at x=1.7 (moved 1.2).
            let stone = place_wall(game);
            let player_ref = game.entity(12).unwrap();
            let moved = player_ref
                .displace(game, [3.0, 0.0, 0.0], MoveCause::SelfMovement)
                .expect("player displace");
            assert!((moved[0] - 1.2).abs() < 1e-6, "moved={moved:?}");
            let pos = game.lan.as_ref().unwrap().hub.guests[0].position;
            assert!((pos[0] - 1.7).abs() < 1e-6, "pos={pos:?}");

            // Verify a relative PlayerPosition packet was sent with all relative flags.
            let packets: Vec<play::PlayerPosition> = rx
                .try_iter()
                .filter_map(|out| {
                    let horizon_client::lan::Out::Packet(body) = out else {
                        return None;
                    };
                    let mut r = horizon_protocol::buf::Reader::new(&body);
                    let id = r.varint().ok()?;
                    match C::decode(id, r.rest()).ok()? {
                        C::PlayerPosition(p) => Some(p),
                        _ => None,
                    }
                })
                .collect();
            assert_eq!(packets.len(), 1);
            let pkt = &packets[0];
            assert!((pkt.position[0] - 1.2).abs() < 1e-6);
            use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X, X_ROT, Y, Y_ROT, Z};
            let expected_flags =
                X | Y | Z | Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
            assert_eq!(pkt.relatives, expected_flags);

            // Even when the floor blocks the whole move, both ground flags must change.
            game.world.set(1, 63, 0, stone).unwrap();
            let mut body = horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(pos[0], pos[1], pos[2]),
            )
            .unwrap();
            body.entity_id = 12;
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.motion = Some(Box::new(body));
                g.on_ground = false;
            });
            assert_eq!(
                player_ref.displace(game, [0.0, -1.0, 0.0], MoveCause::SelfMovement),
                Some([0.0; 3])
            );
            assert_eq!(player_ref.on_ground(game), Some(true));
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(guest.motion.as_ref().unwrap().ground.on_ground);

            // A raised step-height attribute permits climbing onto a whole block.
            game.world.set(1, 64, 1, stone).unwrap();
            assert!(game.living_set_attribute_base(
                mod_api::LivingRef::new(player_ref),
                "minecraft:step_height",
                1.25
            ));
            let step = player_ref
                .displace(game, [0.0, 0.0, 1.0], MoveCause::SelfMovement)
                .unwrap();
            assert_eq!(step, [0.0, 1.0, 1.0]);

            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.game_mode = 3);
            let through = player_ref
                .displace(game, [0.0, -2.0, 0.0], MoveCause::Piston)
                .unwrap();
            assert!((through[1] + 0.51).abs() < 1e-6);
            assert_eq!(player_ref.on_ground(game), Some(false));

            // Riding or sleeping player is refused.
            {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.guests.update(0, |g| g.sleeping = true);
            }
            assert_eq!(
                player_ref.displace(game, [0.5, 0.0, 0.0], MoveCause::SelfMovement),
                None
            );
            {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.guests.update(0, |g| {
                    g.sleeping = false;
                    g.vehicle = Some(99);
                });
            }
            assert_eq!(
                player_ref.displace(game, [0.5, 0.0, 0.0], MoveCause::SelfMovement),
                None
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_set_body_yaw_targets_living_owners_and_respects_overrides() {
        with_game(|game| {
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut zombie = Mob::new(12, zombie_kind, Vec3::ZERO, 10.0);
            zombie.previous_body_yaw = 10.0;
            zombie.needs_sync = false;
            game.mobs.push(zombie);
            let zombie_ref = game.entity(12).unwrap();
            assert_eq!(zombie_ref.set_body_yaw(game, 405.0), Ok(true));
            assert_eq!(zombie_ref.body_yaw(game), Some(405.0));
            assert_eq!(game.mobs[0].previous_body_yaw, 10.0);
            assert!(!game.mobs[0].needs_sync);
            assert_eq!(zombie_ref.set_body_yaw(game, f32::NAN), Ok(false));
            assert_eq!(zombie_ref.set_body_yaw(game, f32::INFINITY), Ok(false));

            // Silverfish override also sets yaw.
            let sf_kind = game
                .res
                .mob_types()
                .get("minecraft:silverfish")
                .unwrap()
                .clone();
            let sf = Mob::new(13, sf_kind, Vec3::ZERO, 0.0);
            game.mobs.push(sf);
            let sf_ref = game.entity(13).unwrap();
            assert_eq!(sf_ref.set_body_yaw(game, 77.0), Ok(true));
            assert_eq!(game.mobs[1].body_yaw, 77.0);
            assert_eq!(game.mobs[1].yaw, 77.0);

            // Armor stand override (26.4 snapToYRot) writes yBodyRot/yBodyRotO/yHeadRot/yHeadRotO.
            let mut stand = horizon_client::entities::ArmorStand::new(14, Vec3::ZERO, 20.0);
            stand.body_yaw = 0.0;
            game.armor_stands.push(stand);
            let stand_ref = game.entity(14).unwrap();
            assert_eq!(stand_ref.set_body_yaw(game, 55.0), Ok(true));
            assert_eq!(stand_ref.body_yaw(game), Some(55.0));
            assert_eq!(stand_ref.head_yaw(game), Some(55.0));

            if let Some(path) = std::env::var_os("HORIZON_BODY_YAW_REFERENCE") {
                let yaw: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                for (i, kind) in ["zombie", "silverfish", "endermite"]
                    .into_iter()
                    .enumerate()
                {
                    let id = 20 + i as u32;
                    let ty = game
                        .res
                        .mob_types()
                        .get(&format!("minecraft:{kind}"))
                        .unwrap()
                        .clone();
                    let mut mob = Mob::new(id, ty, Vec3::ZERO, 0.0);
                    mob.previous_body_yaw = 10.0;
                    game.mobs.push(mob);
                    let entity = game.entity(id).unwrap();
                    assert_eq!(entity.set_body_yaw(game, 405.0), Ok(true));
                    let m = &game.mobs[2 + i];
                    assert_eq!(
                        serde_json::json!([m.yaw, m.body_yaw, m.previous_body_yaw]),
                        yaw[kind],
                        "{kind}"
                    );
                }
                let stand = &mut game.armor_stands[0];
                stand.previous_body_yaw = 10.0;
                assert_eq!(stand_ref.set_body_yaw(game, 405.0), Ok(true));
                let s = &game.armor_stands[0];
                let mut samples = vec![
                    s.yaw,
                    s.body_yaw,
                    s.previous_body_yaw,
                    s.head_yaw,
                    s.previous_head_yaw,
                ];
                game.tickets.update(Some(crate::ticket_levels::Sources {
                    forced: vec![(0, 0)],
                    ..Default::default()
                }));
                game.tick_armor_stands().unwrap();
                samples.push(game.armor_stands[0].body_yaw);
                assert_eq!(serde_json::json!(samples), yaw["armor_stand"]);
            }

            // Stale handle returns Ok(false).
            let stale = mod_api::EntityRef::new(zombie_ref.epoch(), 9999);
            assert_eq!(stale.set_body_yaw(game, 10.0), Ok(false));
        });
    }
}
