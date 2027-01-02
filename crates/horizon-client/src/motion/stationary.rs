use super::*;

impl MotionWorld<'_, '_, '_> {
    pub(super) fn stationary_border_and_hooks_clear(&self, width: f32, pos: Vec3) -> bool {
        if self
            .player
            .border
            .as_ref()
            .is_some_and(|b| b.distance_to_border(pos.x, pos.z) <= f64::from(width) * 0.5 + 1.0)
        {
            return false;
        }
        if self.loop_context.prediction_epoch.is_some()
            && (mod_api::__private::listened(mod_api::HookId::PowderSnowWalkable)
                || mod_api::__private::listened(mod_api::HookId::EntityGravity))
        {
            return false;
        }
        !(self.loop_context.side() == horizon_world::native_load_context::LoopSide::Server
            && (mod_api::__private::listened(mod_api::HookId::EntityMove)
                || mod_api::__private::listened(mod_api::HookId::BlockSpeedFactor)
                || mod_api::__private::listened(mod_api::HookId::Friction)
                || mod_api::__private::listened(mod_api::HookId::BlockJumpFactor)
                || mod_api::__private::listened(mod_api::HookId::IsLadder)))
    }
    pub(super) fn stationary_gravity_and_drag(
        &mut self,
        max_vy: f64,
    ) -> Result<Option<(f64, f32)>> {
        let vy = self.player.velocity.y;
        if vy > max_vy {
            return Ok(None);
        }
        let gravity = living_motion::effective_gravity(self)?;
        if gravity <= 0.0 || gravity.is_nan() || -vy > gravity {
            return Ok(None);
        }
        let drag = living_motion::air_drag(self)?;
        Ok(Some((gravity, drag)))
    }
    pub(super) fn stationary_floor_and_body_clear(
        &self,
        bounds: Aabb,
        y_floor: i32,
        require_minecraft_air_body: bool,
    ) -> Result<bool> {
        let min_x = (bounds.min_position().x - 1.0e-7).floor() as i32;
        let max_x = (bounds.max_position().x + 1.0e-7).floor() as i32;
        let min_z = (bounds.min_position().z - 1.0e-7).floor() as i32;
        let max_z = (bounds.max_position().z + 1.0e-7).floor() as i32;
        let max_y = (bounds.max_position().y + 1.0e-7).floor() as i32;
        let unit_cube = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
        let cached = self.collision_binding.cached_shapes();
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let floor_state = self.scene.block(x, y_floor - 1, z);
                if self.collision_binding.has_context_rule(floor_state) {
                    return Ok(false);
                }
                let Ok(Some(shape)) = cached.cached_shape(floor_state) else {
                    return Ok(false);
                };
                if shape.boxes() != std::slice::from_ref(&unit_cube) {
                    return Ok(false);
                }
                if require_minecraft_air_body {
                    let Some(floor_def) = self.assets.registry.state(floor_state) else {
                        return Ok(false);
                    };
                    if !floor_def.name.starts_with("minecraft:")
                        || crate::block_contact::step_listens(floor_state)
                        || matches!(
                            floor_def.name.as_str(),
                            "minecraft:magma_block"
                                | "minecraft:slime_block"
                                | "minecraft:turtle_egg"
                        )
                        || self.resources.soul_speed_blocks.contains(&floor_def.name)
                    {
                        return Ok(false);
                    }
                }
                let props = self.resources.blocks.get(floor_state)?;
                if props.coefficients.friction != 0.6
                    || props.coefficients.speed_factor != 1.0
                    || props.coefficients.bounce_restitution != 0.0
                    || crate::block_contact::restitution_listens(floor_state)
                    || props.fence
                    || props.wall
                    || props.coefficients.fence_gate
                    || props.water
                    || props.bubble_column
                {
                    return Ok(false);
                }
                for y in y_floor..=max_y {
                    let body_state = self.scene.block(x, y, z);
                    if self.collision_binding.may_collide(body_state)
                        || self.collision_binding.has_context_rule(body_state)
                    {
                        return Ok(false);
                    }
                    if require_minecraft_air_body {
                        let Some(body_def) = self.assets.registry.state(body_state) else {
                            return Ok(false);
                        };
                        if !matches!(
                            body_def.name.as_str(),
                            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                        ) {
                            return Ok(false);
                        }
                    } else {
                        let props = self.resources.blocks.get(body_state)?;
                        if props.coefficients.speed_factor != 1.0
                            || props.water
                            || props.bubble_column
                        {
                            return Ok(false);
                        }
                    }
                }
            }
        }
        Ok(true)
    }
    pub(super) fn try_fast_stationary_replayed_tick(
        &mut self,
        keys: crate::sprint::Keys,
        sprinting: bool,
    ) -> Result<bool> {
        if keys.forward
            || keys.backward
            || keys.left
            || keys.right
            || keys.jump
            || keys.shift
            || keys.sprint
            || keys.analog.is_some_and(|v| v != [0.0, 0.0])
            || sprinting
            || !self.entities.is_empty()
        {
            return Ok(false);
        }
        let p = &*self.player;
        if !p.client_side
            || !p.collision_exclusions.is_empty()
            || p.sprinting
            || p.spectator
            || p.flying
            || p.fall_flying
            || p.swimming
            || p.is_passenger
            || p.sleeping
            || p.auto_jump_time != 0
            || p.was_jumping
            || p.jump_trigger_time != 0
            || p.shift_key_down
            || p.local_crouching
            || p.pose != crate::pose::Pose::Standing
            || p.health.dead_or_dying()
            || p.nudge != [None; 2]
            || p.glide_ending
            || p.fall_fly_ticks != 0
            || p.fall_distance != 0.0
            || p.no_jump_delay != 0
            || p.stuck_multiplier != Vec3::ZERO
            || p.status.slow_falling
            || p.status.levitation.is_some()
            || p.in_powder_snow
            || p.was_in_powder_snow
            || p.ticks_frozen != 0
            || p.auto_spin_attack_ticks != 0
            || p.air != 300
            || p.fire_ticks != -20
            || p.fluids.first_tick
            || p.fluids.was_touching_water
            || p.fluids.was_eye_in_water
            || p.is_in_lava()
            || !p.fluids.interaction.trackers().is_empty()
            || p.fluids.boat.is_some()
            || !p.ground.on_ground
            || p.ground.on_ground_no_blocks
            || p.velocity.x * p.velocity.x + p.velocity.z * p.velocity.z >= 9.0e-6
            || p.steps.movement > p.steps.next_step
            || !p.attributes.updates().is_empty()
            || !p.history.records().is_empty()
            || p.location_effects.on_soul_speed_block
            || !p.position.x.is_finite()
            || !p.position.y.is_finite()
            || !p.position.z.is_finite()
            || p.position.y != p.position.y.floor()
        {
            return Ok(false);
        }
        let speed_key = p.attributes.key("minecraft:movement_speed");
        if p.attributes.lookup(speed_key.as_ref()).is_none()
            || self
                .player
                .attributes
                .has_modifier(speed_key, "minecraft:powder_snow")
                .map_err(attribute_error)?
        {
            return Ok(false);
        }
        if let Some(bounce_key) = self.player.attributes.key("minecraft:bounciness")
            && self
                .player
                .attributes
                .value(Some(bounce_key), ValueKind::Computed)
                .map_err(attribute_error)?
                != 0.0
        {
            return Ok(false);
        }
        let Some((gravity, drag)) = self.stationary_gravity_and_drag(-0.003)? else {
            return Ok(false);
        };
        let p = &*self.player;
        let position = p.position;
        let bounds = p.bounds();
        if !self.stationary_border_and_hooks_clear(p.dimensions.width, position) {
            return Ok(false);
        }
        let Some(supporting) = self.try_flat_unit_cube_support(true, position, bounds) else {
            return Ok(false);
        };
        // Deflate past `cells_without_collision`'s `1e-7` cell expansion so exact
        // integer feet coordinates (`y = 64.0`) cannot round below `y_floor`.
        if !self
            .scene
            .chunks
            .contains_key(&(supporting.x >> 4, supporting.z >> 4))
            || !self
                .collisions()
                .cells_without_collision(bounds.deflate(Vec3::new(1.0e-6, 1.0e-6, 1.0e-6)))
            || !self.stationary_floor_and_body_clear(bounds, position.y.floor() as i32, true)?
        {
            return Ok(false);
        }
        let speed = self.player.attribute("minecraft:movement_speed")? as f32;
        self.player.health.advance_clock();
        self.player
            .peaceful_regeneration(self.loop_context, self.scene.health_rules)?;
        let p = &mut *self.player;
        p.was_auto_jump = false;
        p.was_in_powder_snow = false;
        p.in_powder_snow = false;
        p.was_jumping = false;
        p.jumping = false;
        p.old_position = position;
        p.move_vector = [0.0, 0.0];
        p.applied_input = [0.0, 0.0];
        p.ground.on_ground = true;
        p.ground.horizontal_collision = false;
        p.ground.on_ground_no_blocks = false;
        p.ground.supporting_block = Some(supporting);
        p.collision = horizon_world::entity_move::CollisionFlags {
            horizontal: false,
            vertical: true,
            below: true,
            minor: false,
        };
        p.on_climbable = false;
        p.fire_ticks = -20;
        p.head_yaw = p.yaw;
        p.speed = speed;
        p.velocity = Vec3::new(0.0, (-gravity) * f64::from(drag), 0.0);
        Ok(true)
    }
    pub(super) fn try_flat_unit_cube_support(
        &self,
        below: bool,
        position: Vec3,
        bounds: Aabb,
    ) -> Option<BlockPos> {
        if !below
            || !position.x.is_finite()
            || !position.y.is_finite()
            || !position.z.is_finite()
            || position.y != position.y.floor()
        {
            return None;
        }
        let y_floor = position.y.floor() as i32;
        let support_y = y_floor - 1;
        let min_x = (bounds.min_position().x - 1.0e-7).floor() as i32;
        let max_x = (bounds.max_position().x + 1.0e-7).floor() as i32;
        let min_z = (bounds.min_position().z - 1.0e-7).floor() as i32;
        let max_z = (bounds.max_position().z + 1.0e-7).floor() as i32;
        let unit_cube = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
        let cached = self.collision_binding.cached_shapes();
        let mut selected = None;
        let mut closest = f64::MAX;
        let dy = f64::from(support_y) + 0.5 - position.y;
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let state = self.scene.block(x, support_y, z);
                if self.collision_binding.has_context_rule(state) {
                    return None;
                }
                let Ok(Some(shape)) = cached.cached_shape(state) else {
                    return None;
                };
                if shape.boxes() != std::slice::from_ref(&unit_cube) {
                    return None;
                }
                if f64::from(x) < bounds.max_position().x
                    && f64::from(x + 1) > bounds.min_position().x
                    && f64::from(z) < bounds.max_position().z
                    && f64::from(z + 1) > bounds.min_position().z
                {
                    let p = BlockPos::new(x, support_y, z);
                    let dx = f64::from(x) + 0.5 - position.x;
                    let dz = f64::from(z) + 0.5 - position.z;
                    let distance = dx * dx + dy * dy + dz * dz;
                    if distance < closest
                        || distance == closest
                            && selected.is_none_or(|old| {
                                horizon_world::ground_support::compare_positions(old, p) < 0
                            })
                    {
                        selected = Some(p);
                        closest = distance;
                    }
                }
            }
        }
        selected
    }

    /// ServerPlayer's own travel: the server simulates a player too
    /// (`MoveSimulationType.AUTHORITATIVE_SIDE_AND_SERVER`), with no input
    /// (it never sets xxa/zza). Only the delta movement it leaves stays: it
    /// is what a hurt sends the player (`ServerEntity.sendChanges`), and
    /// what the next knockback starts from; the client's next move places
    /// the player.
    pub fn server_travel(&mut self) -> Result<()> {
        self.player.drop_tiny_velocity();
        if let Some((gravity, drag)) = self.can_fast_ground_server_travel()? {
            self.player.velocity = Vec3::new(0.0, (-gravity) * f64::from(drag), 0.0);
            return Ok(());
        }
        let p = &mut *self.player;
        let (position, ground, collision) = (p.position, p.ground, p.collision);
        // The travel starts from an empty history and its records are dropped after:
        // a kept empty one (cleared, its capacity stays) saves a regrow every tick.
        let (history, fall_distance, steps) = (
            std::mem::replace(&mut p.history, SERVER_TRAVEL_HISTORY.take()),
            p.fall_distance,
            p.steps,
        );
        // The copy's landing must not end the wind charge impulse context:
        // a burst at jump touchdown launches the real player, whose landing
        // still measures from the impact point (#25258).
        let impulse = p.impulse;
        let events = p.events.len();
        p.server_copy = true;
        let travelled = self.player_travel(Vec3::ZERO);
        let p = &mut *self.player;
        p.server_copy = false;
        (p.position, p.ground, p.collision) = (position, ground, collision);
        let mut scratch = std::mem::replace(&mut p.history, history);
        scratch.clear();
        SERVER_TRAVEL_HISTORY.set(scratch);
        (p.fall_distance, p.steps) = (fall_distance, steps);
        p.impulse = impulse;
        // The wall hit is the server's own: its sound and damage events stay.
        let kept: Vec<_> = p
            .wall_hit_events
            .take()
            .map(|span| p.events.drain(span).collect())
            .unwrap_or_default();
        p.events.truncate(events);
        p.events.extend(kept);
        travelled
    }
    pub(super) fn can_fast_ground_server_travel(&mut self) -> Result<Option<(f64, f32)>> {
        let p = &*self.player;
        if !self.entities.is_empty()
            || !p.collision_exclusions.is_empty()
            || p.spectator
            || p.flying
            || p.fall_flying
            || p.swimming
            || p.is_passenger
            || p.sleeping
            || p.jumping
            || p.auto_spin_attack_ticks != 0
            || p.fluids.was_touching_water
            || p.is_in_lava()
            || p.mod_fluid().is_some()
            || p.in_powder_snow
            || p.was_in_powder_snow
            || !p.ground.on_ground
            || p.ground.on_ground_no_blocks
            || p.fall_distance != 0.0
            || p.velocity.x != 0.0
            || p.velocity.z != 0.0
            || p.stuck_multiplier != Vec3::ZERO
            || p.status.slow_falling
            || p.status.levitation.is_some()
            || p.position.y != p.position.y.floor()
            || !p.position.x.is_finite()
            || !p.position.y.is_finite()
            || !p.position.z.is_finite()
        {
            return Ok(None);
        }
        let Some((gravity, drag)) = self.stationary_gravity_and_drag(0.0)? else {
            return Ok(None);
        };
        let p = &*self.player;
        let bounds = p.bounds();
        if !self.stationary_border_and_hooks_clear(p.dimensions.width, p.position) {
            return Ok(None);
        }
        let y_floor = p.position.y.floor() as i32;
        let min_x = (bounds.min_position().x - 1.0e-7).floor() as i32;
        let max_x = (bounds.max_position().x + 1.0e-7).floor() as i32;
        let min_z = (bounds.min_position().z - 1.0e-7).floor() as i32;
        let max_z = (bounds.max_position().z + 1.0e-7).floor() as i32;
        if p.ground.supporting_block.is_some_and(|sb| {
            sb.y != y_floor - 1 || sb.x < min_x || sb.x > max_x || sb.z < min_z || sb.z > max_z
        }) {
            return Ok(None);
        }
        if !self.stationary_floor_and_body_clear(bounds, y_floor, false)? || self.climbable()? {
            return Ok(None);
        }
        Ok(Some((gravity, drag)))
    }
}
