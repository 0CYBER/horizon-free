use super::*;

impl crate::auto_jump::AutoJumpWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn collision_shape(&mut self, p: BlockPos) -> Result<horizon_core::geometry::VoxelShape> {
        let context = self.context();
        let state = self.block(p);
        let binding = self.collision_binding;
        Ok(binding.collision_shape_with_context(&mut self.collisions(), state, p, &context)?)
    }
    fn collision_boxes(&mut self, bounds: Aabb) -> Result<Vec<Aabb>> {
        // EntityGetter.getEntityCollisions queries with a small inflation, and
        // CollisionGetter.getCollisions returns these before block shapes.
        let query = bounds.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        let mut boxes: Vec<_> = self
            .entities
            .iter()
            .copied()
            .filter(|b| b.intersects(query))
            .collect();
        let context = self.context();
        let mut scene = self.collisions();
        for hit in horizon_world::block_collision_scan::BlockCollisionScan::new(
            &mut scene, context, bounds, false, 1_000_000,
        )? {
            boxes.extend_from_slice(hit?.shape.boxes());
        }
        Ok(boxes)
    }
}
// Current resident movement domain: dry, standing, no vehicles or gliding.
// The shared kernel also handles swimming/crouching/flight when those states
// are supplied by their eventual runtime bindings.
impl MovementStatisticsWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn passenger(&mut self) -> Result<bool> {
        Ok(self.player.is_passenger)
    }
    fn swimming(&mut self) -> Result<bool> {
        Ok(self.player.swimming)
    }
    fn eyes_in_water(&mut self) -> Result<bool> {
        Ok(self.player.is_eye_in_fluid(WATER))
    }
    fn in_water(&mut self) -> Result<bool> {
        Ok(self.player.fluids.was_touching_water)
    }
    fn on_climbable(&mut self) -> Result<bool> {
        self.climbable()
    }
    fn on_ground(&mut self) -> Result<bool> {
        Ok(self.player.ground.on_ground)
    }
    fn sprinting(&mut self) -> Result<bool> {
        Ok(self.player.sprinting)
    }
    fn crouching(&mut self) -> Result<bool> {
        Ok(self.player.pose == crate::pose::Pose::Crouching)
    }
    fn fall_flying(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn award(&mut self, stat: MovementStat, amount: i32) -> Result<()> {
        self.player
            .events
            .push(MotionEvent::Health(crate::health::HealthEvent::Statistic {
                name: stat.name(),
                amount,
            }));
        Ok(())
    }
    fn exhaust(&mut self, amount: f32) -> Result<()> {
        self.player.cause_food_exhaustion(amount);
        Ok(())
    }
}
impl MovementBlockProvider for MotionWorld<'_, '_, '_> {
    type Error = io::Error;
    fn movement_block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
        Ok(self.block(p))
    }
}
impl EdgeBackoffWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn max_up_step(&mut self) -> Result<f32> {
        Ok(self.player.attribute("minecraft:step_height")? as f32)
    }
    fn staying_on_ground_surface(&mut self) -> Result<bool> {
        let mut staying = self.player.shift_key_down;
        native_player_stays_on_ground_surface(
            self.loop_context,
            self.player.entity_id as u32,
            &mut staying,
        );
        Ok(staying)
    }
    fn on_ground(&mut self) -> Result<bool> {
        Ok(self.player.ground.on_ground)
    }
    fn no_collision(&mut self, bounds: Aabb) -> Result<bool> {
        if let Some(reads) = &mut self.player.collision_reads {
            reads.push(bounds);
        }
        self.no_player_collision(bounds)
    }
}

impl EntityMoveWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn no_physics(&self) -> bool {
        self.player.spectator
    }
    fn position(&self) -> Vec3 {
        self.player.position
    }
    fn set_position(&mut self, p: Vec3) -> Result<()> {
        let from = std::mem::replace(&mut self.player.position, p);
        position_observer::notify_position_written(from, p, self.player);
        Ok(())
    }
    fn record_movement(&mut self, mover: MoverType, movement: Vec3) -> Result<()> {
        self.player
            .events
            .push(MotionEvent::Recorded { mover, movement });
        Ok(())
    }
    fn collision_flags(&self) -> CollisionFlags {
        self.player.collision
    }
    fn set_collision_flags(&mut self, value: CollisionFlags) {
        self.player.collision = value;
    }
    /// `Entity.limitPistonMovement`: the per-tick 0.51-block budget shared by
    /// every move on an axis. A failed game-time read leaves the accumulator
    /// as it was, as native does.
    fn limit_piston_movement(&mut self, movement: Vec3) -> Result<Vec3> {
        let time = self.scene.game_time;
        self.player
            .piston
            .limit(movement, || Ok::<i64, Box<dyn std::error::Error>>(time))
    }
    fn stuck_multiplier(&self) -> Vec3 {
        self.player.stuck_multiplier
    }
    fn set_stuck_multiplier(&mut self, value: Vec3) {
        self.player.stuck_multiplier = value;
    }
    fn velocity(&mut self) -> Result<Vec3> {
        Ok(self.player.velocity)
    }
    fn set_velocity(&mut self, value: Vec3) -> Result<()> {
        self.player.velocity = value;
        Ok(())
    }
    fn back_off_edge(&mut self, movement: Vec3, mover: MoverType) -> Result<Vec3> {
        let input = EdgeBackoffInput {
            movement,
            bounds: self.player.bounds(),
            // Player.maybeBackOffFromEdge: not while flying.
            flying: self.player.flying,
            self_or_player: matches!(mover, MoverType::SelfMovement | MoverType::Player),
            fall_distance: self.player.fall_distance,
            query_budget: 1_000_000,
        };
        let kept = self.player.collision_reads.as_ref().map(Vec::len);
        let backed = edge_backoff::back_off_from_edge(self, input)
            .map_err(|e| io::Error::other(e.to_string()).into());
        // Up to one probe per 0.05 blocks of the move: kept as the box around them all.
        if let (Some(kept), Some(reads)) = (kept, &mut self.player.collision_reads) {
            let probes = reads.drain(kept..).reduce(Aabb::union_bounds);
            reads.extend(probes);
        }
        backed
    }
    fn collide(&mut self, movement: Vec3) -> Result<Vec3> {
        let max_step = self.player.attribute("minecraft:step_height")? as f32;
        self.resolve_player_movement(movement, max_step)
    }
    fn movement_history(&mut self) -> &mut MovementHistory {
        &mut self.player.history
    }
    fn locally_authoritative(&mut self) -> Result<bool> {
        Ok(!self.player.server_copy)
    }
    fn set_on_ground_with_movement(
        &mut self,
        below: bool,
        horizontal: bool,
        movement: Vec3,
    ) -> Result<()> {
        let position = self.player.position;
        let bounds = self.player.bounds();
        if let Some(supporting) = self.try_flat_unit_cube_support(below, position, bounds) {
            self.player.ground.on_ground = below;
            self.player.ground.horizontal_collision = horizontal;
            self.player.ground.on_ground_no_blocks = false;
            self.player.ground.supporting_block = Some(supporting);
            return Ok(());
        }
        let context = self.context();
        let mut collisions = SceneCollisions {
            world: self.scene,
            binding: self.collision_binding,
            subject: Some(Self::player_powder_snow_subject(
                self.player,
                self.loop_context,
            )),
        };
        self.player.ground.set_with_movement(
            below,
            horizontal,
            bounds,
            Some(movement),
            |bounds| find_supporting_block(&mut collisions, context, position, bounds, 1_000_000),
        )?;
        Ok(())
    }
    /// `LocalPlayer.isHorizontalCollisionMinor`: the move that hit a wall was
    /// within 8 degrees of the direction the input asked for.
    fn minor_horizontal_collision(&mut self, movement: Vec3) -> Result<bool> {
        Ok(horizontal_collision_minor(
            self.player.movement_trig.sin_cos(self.player.yaw),
            self.player.applied_input,
            movement,
        ))
    }
    fn legacy_on_position(&mut self) -> Result<BlockPos> {
        self.support(movement_support::LEGACY_SUPPORT_OFFSET)
    }
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId> {
        Ok(self.block(p))
    }
    fn can_simulate(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn restitute(&mut self, state: BlockStateId, x: bool, z: bool, resolved: Vec3) -> Result<()> {
        let input = RestitutionInput {
            block: state,
            collided_x: x,
            collided_z: z,
            vertical_collision: self.player.collision.vertical,
            collision_below: self.player.collision.below,
            living: true,
            resolved_movement: resolved,
            fall_distance: self.player.fall_distance,
        };
        movement_restitution::restitute_movement(self, input)
    }
    fn client_side(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn movement_emission(&mut self) -> Result<MovementEmission> {
        <Self as MovementEmissionWorld>::movement_emission(self)
    }
    fn passenger(&mut self) -> Result<bool> {
        Ok(self.player.is_passenger)
    }
    /// `Entity.applyMovementEmissionAndPlaySound`: a footstep (`Emission`)
    /// only once the walked distance passes `nextStep`. Emitting on every
    /// move played a step sound each tick, even standing still on the
    /// ground (gravity moves the player every tick), as an endless loop.
    fn apply_movement_emission(
        &mut self,
        kind: MovementEmission,
        movement: Vec3,
        position: BlockPos,
        state: BlockStateId,
    ) -> Result<()> {
        emission::apply_movement_emission(self, kind, movement, position, state)
    }
    fn block_speed_factor(&mut self) -> Result<f32> {
        self.player_block_speed_factor()
    }
}
// The player's footsteps and swim sounds. Flapping and the step game event
// are not bound here (the sculk listeners track the player's steps themselves).
impl MovementEmissionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type State = BlockStateId;
    fn distances(&self) -> MovementDistances {
        self.player.steps
    }
    fn set_movement_distance(&mut self, value: f32) {
        self.player.steps.movement = value;
    }
    fn set_flight_distance(&mut self, value: f32) {
        self.player.steps.flight = value;
    }
    fn set_next_step(&mut self, value: f32) {
        self.player.steps.next_step = value;
    }
    fn on_position(&mut self) -> Result<BlockPos> {
        self.support(movement_support::ON_SUPPORT_OFFSET)
    }
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId> {
        Ok(self.block(p))
    }
    fn is_air(&mut self, s: BlockStateId) -> Result<bool> {
        let name = &self
            .assets
            .registry
            .state(s)
            .ok_or("missing scene state")?
            .name;
        Ok(matches!(
            name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        ))
    }
    fn climbable_tag(&mut self, s: BlockStateId) -> Result<bool> {
        let name = &self
            .assets
            .registry
            .state(s)
            .ok_or("missing scene state")?
            .name;
        Ok(self.resources.climbable.contains(name))
    }
    fn is_powder_snow(&mut self, s: BlockStateId) -> Result<bool> {
        let name = &self
            .assets
            .registry
            .state(s)
            .ok_or("missing scene state")?
            .name;
        Ok(name == "minecraft:powder_snow")
    }
    fn on_ground(&mut self) -> Result<bool> {
        Ok(self.player.ground.on_ground)
    }
    fn crouching(&mut self) -> Result<bool> {
        Ok(self.player.pose == crate::pose::Pose::Crouching)
    }
    fn on_rails(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn swimming(&mut self) -> Result<bool> {
        Ok(self.player.swimming)
    }
    fn in_water(&mut self) -> Result<bool> {
        Ok(self.player.fluids.was_touching_water)
    }
    /// `Player.playStepSound`: in water a swim sound, then the step muffled;
    /// on land the step of an inside-sound block above the floor, or of a
    /// combination block above it with the floor's step muffled.
    fn walking_step_sound(&mut self, position: BlockPos, state: BlockStateId) -> Result<()> {
        let muffled = self.player.fluids.was_touching_water;
        let mut stepped = false;
        if muffled {
            self.water_swim_sound()?;
        } else {
            // Entity.getPrimaryStepSoundBlockPos.
            let above = BlockPos {
                y: position.y + 1,
                ..position
            };
            let above_state = self.block(above);
            let name = &self
                .assets
                .registry
                .state(above_state)
                .ok_or("missing scene state")?
                .name;
            let combination = self.resources.combination_step_sound.contains(name);
            if combination || self.resources.inside_step_sound.contains(name) {
                self.player.events.push(MotionEvent::Emission {
                    position: above,
                    state: above_state,
                    muffled: false,
                });
                if combination {
                    // Entity.playCombinationStepSounds.
                    self.player.events.push(MotionEvent::Emission {
                        position,
                        state,
                        muffled: true,
                    });
                }
                stepped = true;
            }
        }
        if !stepped {
            self.player.events.push(MotionEvent::Emission {
                position,
                state,
                muffled,
            });
        }
        // Entity.walkingStepSound: the amethyst chime after the step, by the
        // floor's state even when the step sound was the block above's.
        let name = &self
            .assets
            .registry
            .state(state)
            .ok_or("missing scene state")?
            .name;
        let tick = self.player.health.tick_count;
        if self.resources.crystal_sound.contains(name)
            && tick >= self.player.last_crystal_sound_play_tick + 20
        {
            // Entity.playAmethystStepSound
            let elapsed = f64::from(tick - self.player.last_crystal_sound_play_tick);
            let decayed = self.player.crystal_sound_intensity * 0.997_f64.powf(elapsed) as f32;
            let intensity = 1.0_f32.min(decayed + 0.07);
            self.player.crystal_sound_intensity = intensity;
            let pitch = 0.5 + intensity * self.player.random.next_float() * 1.2;
            let volume = 0.1 + intensity * 1.2;
            self.player
                .events
                .push(MotionEvent::Chime { volume, pitch });
            self.player.last_crystal_sound_play_tick = tick;
        }
        Ok(())
    }
    fn step_event(&mut self, _: BlockStateId) -> Result<()> {
        Ok(())
    }
    fn next_step(&mut self) -> Result<f32> {
        Ok(self.player.steps.next_step())
    }
    /// `Entity.waterSwimSound` and `playSwimSound`.
    fn water_swim_sound(&mut self) -> Result<()> {
        let v = self.player.velocity;
        let volume = 1.0_f32.min(
            (v.x * v.x * f64::from(0.2_f32) + v.y * v.y + v.z * v.z * f64::from(0.2_f32)).sqrt()
                as f32
                * 0.35,
        );
        let random = &mut self.player.random;
        let pitch = 1.0 + (random.next_float() - random.next_float()) * 0.4;
        self.player.events.push(MotionEvent::Swim { volume, pitch });
        Ok(())
    }
    fn entity_event(&mut self, _: MovementEvent) -> Result<()> {
        Ok(())
    }
    fn flapping(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn on_flap(&mut self) -> Result<()> {
        Ok(())
    }
    /// `Player.getMovementEmission`: nothing while flying or sneaking on
    /// the ground.
    fn movement_emission(&mut self) -> Result<MovementEmission> {
        let discreet = self.player.ground.on_ground && self.player.shift_key_down;
        Ok(if self.player.flying || discreet {
            MovementEmission::None
        } else {
            MovementEmission::All
        })
    }
}
impl RestitutionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn suppressing_bounce(&mut self) -> Result<bool> {
        Ok(self.player.shift_key_down)
    }
    fn entity_bounciness(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:bounciness")
    }
    fn velocity(&mut self) -> Result<Vec3> {
        Ok(self.player.velocity)
    }
    fn effective_gravity(&mut self) -> Result<f64> {
        living_motion::effective_gravity(self)
    }
    fn block_suppresses_bounce(&mut self, state: BlockStateId) -> Result<bool> {
        Ok(self.resources.blocks.get(state)?.suppresses_bounce)
    }
    fn block_bounce_restitution(&mut self, state: BlockStateId) -> Result<f32> {
        self.part_bounce_restitution(state)
    }
    fn air_drag(&mut self) -> Result<f32> {
        living_motion::air_drag(self)
    }
    fn movement_support_position(&mut self) -> Result<BlockPos> {
        self.support(movement_support::MOVEMENT_SUPPORT_OFFSET)
    }
    fn bounce_on(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        fall_distance: f64,
        movement: Vec3,
    ) -> Result<Vec3> {
        self.player.events.push(MotionEvent::Bounce {
            state,
            position,
            fall_distance,
        });
        self.resources
            .landing
            .bounce_on(
                self,
                state,
                position,
                horizon_world::block_landing::LandingEntityKind::Player,
            )
            .map_err(|e| e.to_string())?;
        Ok(crate::block_contact::bounce(
            &mut crate::health::DamageLevel::of(
                &mut *self.scene,
                &self.assets.registry,
                self.tag_items,
                self.block_registries,
                self.damage_hooks,
            ),
            crate::block_contact::Contact {
                entity: self.player.entity_id,
                kind: "minecraft:player",
                state,
                position,
            },
            fall_distance,
            movement,
        ))
    }
    fn bounce_event(&mut self) -> Result<()> {
        Ok(())
    }
    fn mark_position_for_sync(&mut self) {
        self.player.sync_position = true;
    }
    fn set_velocity(&mut self, value: Vec3) -> Result<()> {
        self.player.velocity = value;
        Ok(())
    }
}
impl LivingMotionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn velocity(&self) -> Vec3 {
        self.player.velocity
    }
    fn set_velocity(&mut self, v: Vec3) -> Result<()> {
        self.player.velocity = v;
        Ok(())
    }
    fn adjust_jump_power(&mut self, mut power: f32) -> f32 {
        let view = crate::health::LiveEntityView::player(self.player, None);
        native_living_jump_power(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            &view,
            &mut power,
        );
        power
    }
    fn jump_strength(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:jump_strength")
    }
    fn block_jump_factor(&mut self) -> Result<f32> {
        let location = self.location();
        let context = self.loop_context;
        Ok(movement_support::block_jump_factor(
            &mut RegistryMovementWorld {
                properties: &self.resources.blocks,
                world: self,
                edits: &ModBlockFactors(context),
            },
            location,
        )?)
    }
    fn has_jump_boost(&mut self) -> Result<bool> {
        Ok(self.player.status.jump_boost.is_some())
    }
    fn jump_boost_amplifier(&mut self) -> Result<i32> {
        self.player
            .status
            .jump_boost
            .ok_or_else(|| "absent jump boost".into())
    }
    fn sprinting(&mut self) -> Result<bool> {
        Ok(self.player.sprinting)
    }
    fn yaw(&mut self) -> Result<f32> {
        Ok(self.player.yaw)
    }
    fn jump_rotation(&mut self) -> Result<(f32, f32)> {
        Ok(self.player.movement_trig.sin_cos(self.player.yaw))
    }
    fn mark_needs_sync(&mut self) {
        self.player.needs_sync = true;
    }
    fn no_gravity(&mut self) -> Result<bool> {
        Ok(self.player.no_gravity)
    }
    fn gravity_attribute(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:gravity")
    }
    fn has_slow_falling(&mut self) -> Result<bool> {
        Ok(self.player.status.slow_falling)
    }
    fn controlling_passenger_is_player(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn speed(&mut self) -> Result<f32> {
        Ok(self.player.attribute("minecraft:movement_speed")? as f32)
    }
    fn omnidirectional_air_mover(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn air_drag_modifier(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:air_drag_modifier")
    }
}
