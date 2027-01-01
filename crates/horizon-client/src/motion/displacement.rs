use super::*;

impl MotionWorld<'_, '_, '_> {
    pub fn jump_from_ground(&mut self) -> Result<()> {
        living_motion::jump_from_ground(self)?;
        if !self.player.replaying {
            fire_living_jump(
                self.loop_context,
                self.player.entity_id as u32,
                "minecraft:player",
                self.player.velocity,
            );
        }
        self.player
            .events
            .push(MotionEvent::Health(crate::health::HealthEvent::Statistic {
                name: "jump",
                amount: 1,
            }));
        self.player
            .cause_food_exhaustion(if self.player.sprinting { 0.2 } else { 0.05 });
        Ok(())
    }
    /// LivingEntity.travelFallFlying with updateFallFlyingMovement.
    pub(super) fn travel_fall_flying(&mut self, gate: &mut MoveGate) -> Result<()> {
        let v = self.player.velocity;
        let move_h = (v.x * v.x + v.z * v.z).sqrt();
        let gravity = living_motion::effective_gravity(self)?;
        self.player.velocity = fall_flying_movement(
            self.player.movement_trig,
            v,
            self.player.pitch,
            self.player.yaw,
            gravity,
        );
        let movement = self.player.velocity;
        self.move_self(gate, movement)?;
        // LivingEntity.travelFallFlying only calls handleFallFlyingCollisions
        // when `!this.level().isClientSide()`. On the server it compares the
        // horizontal speed before `updateFallFlyingMovement` with the delta
        // `Entity.move` leaves (the collided axes zeroed), plays
        // `getFallDamageSound((int) dmg)` (which `Player.playSound` broadcasts
        // excluding the glider), and deals `fly_into_wall` damage.
        if !self.player.client_side && self.player.collision.horizontal {
            let v = self.player.velocity;
            let after_h = (v.x * v.x + v.z * v.z).sqrt();
            let dmg = fly_into_wall_damage(move_h, after_h);
            if dmg > 0.0 {
                let first = self.player.events.len();
                // getFallDamageSound((int) dmg)
                let sound = if dmg as i32 > 4 {
                    crate::landing::SceneSound::BigFall
                } else {
                    crate::landing::SceneSound::SmallFall
                };
                self.player
                    .events
                    .push(MotionEvent::Fall(crate::landing::FallEvent::Sound {
                        sound,
                        position: None,
                        volume: 1.0,
                        pitch: 1.0,
                    }));
                let id = self
                    .resources
                    .health
                    .damage
                    .id("minecraft:fly_into_wall")
                    .ok_or("missing fly_into_wall damage type")?;
                let rules = self.scene.health_rules;
                self.player.hurt(
                    &mut crate::health::DamageLevel::of(
                        self.scene,
                        &self.assets.registry,
                        self.tag_items,
                        self.block_registries,
                        self.damage_hooks,
                    ),
                    self.health,
                    rules,
                    id,
                    dmg,
                )?;
                if self.player.server_copy {
                    self.player.wall_hit_events = Some(first..self.player.events.len());
                }
            }
        }
        Ok(())
    }
    /// `Entity.move(MoverType.SHULKER_BOX or SHULKER, movement)`: a shulker
    /// box's or a shulker's lid pushed the player. An ordinary move — the
    /// collision scan steps and reads the ground flag — whose end writes the
    /// ground state (`Entity.setOnGroundWithMovement`): a lid lifting the body
    /// off the ground leaves it airborne, and the next tick's gravity lands it
    /// on the lid again instead of the client holding it on a stale ground.
    pub fn lid_push(&mut self, mover: MoverType, movement: Vec3) -> Result<()> {
        let gate = crate::move_gate::armed(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            mover,
            movement,
        );
        if gate.skipped() {
            return Ok(());
        }
        entity_move::move_entity(self, mover, gate.delta())
    }
    /// `PistonMovingBlockEntity.moveEntityByPiston`: the player's ordinary
    /// `Entity.move` owns the limiter and collision flags. Even a spent budget
    /// leaves an immediate block-contact check at the resulting position.
    pub fn piston_push(&mut self, movement: Vec3) -> Result<()> {
        let gate = crate::move_gate::armed(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            MoverType::Piston,
            movement,
        );
        if gate.skipped() {
            return Ok(());
        }
        let from = self.player.position;
        self.move_local(MoverType::Piston, gate.delta())?;
        if self.player.block_effects {
            self.effects_from_blocks_for(BlockPass::Client, Some(from))?;
        }
        self.player.history.remove_latest();
        Ok(())
    }

    /// `Entity.move(SELF)`: a game-side move gate has already admitted the mod's
    /// displacement. Run the normal player physics, then refresh the actual
    /// support under the new footprint (including a step with no requested Y).
    pub fn move_player_displacement(&mut self, gate: &MoveGate) -> Result<()> {
        self.move_player_displacement_with(gate, Self::refresh_displacement_support)
    }

    pub(super) fn move_player_displacement_with(
        &mut self,
        gate: &MoveGate,
        refresh_after: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let saved_player = self.player.clone();
        let pending_len = crate::block_contact::pending_len();
        let result = (|| {
            if !self.player.ground.on_ground {
                self.refresh_displacement_support()?;
            }
            entity_move::move_entity(self, MoverType::SelfMovement, gate.delta())?;
            refresh_after(self)
        })();
        if result.is_err() {
            *self.player = saved_player;
            crate::block_contact::truncate_pending(pending_len);
        }
        result
    }

    /// Apply the server's resolved translation in this player's predicted frame,
    /// not as velocity or an absolute correction. If walking already changed
    /// the footprint, clip the granted translation again; do not grant a new step.
    pub fn predict_player_displacement(&mut self, delta: Vec3) -> Result<()> {
        let movement = if self.player.spectator {
            delta
        } else {
            self.resolve_player_movement(delta, 0.0)?
        };
        self.player.position = self.player.position.add_vector(movement);
        self.refresh_displacement_support()
    }

    pub(super) fn refresh_displacement_support(&mut self) -> Result<()> {
        let position = self.player.position;
        let bounds = self.player.bounds();
        let context = self.context();
        let mut scene = self.collisions();
        let mut ground = self.player.ground;
        ground.supporting_block = None;
        ground.on_ground_no_blocks = false;
        let blocks = !self.player.spectator;
        ground.check_support(blocks, bounds, None, |area| {
            let exclusions = self.player.collision_exclusions.boxes();
            if exclusions.is_empty() {
                find_supporting_block(&mut scene, context, position, area, 1_000_000)
            } else {
                find_supporting_block(
                    &mut collision_exclusions::Excluding {
                        world: &mut scene,
                        boxes: exclusions,
                    },
                    context,
                    position,
                    area,
                    1_000_000,
                )
            }
        })?;
        let min = bounds.min_position();
        let max = bounds.max_position();
        let feet = Aabb::new(
            Vec3::new(min.x, min.y - 1.0e-6, min.z),
            Vec3::new(max.x, min.y, max.z),
        );
        ground.on_ground = ground.supporting_block.is_some()
            || (blocks && self.entities.iter().any(|bounds| bounds.intersects(feet)));
        ground.on_ground_no_blocks = ground.on_ground && ground.supporting_block.is_none();
        self.player.ground = ground;
        Ok(())
    }

    pub(super) fn resolve_player_movement(
        &mut self,
        movement: Vec3,
        max_step: f32,
    ) -> Result<Vec3> {
        let bounds = self.player.bounds();
        if let Some(reads) = &mut self.player.collision_reads {
            // What `resolve_world_movement` scans at most: the sweep, and a step's raised box.
            reads.push(bounds.expand_towards(movement).expand_towards(Vec3::new(
                0.0,
                f64::from(max_step.max(0.0)),
                0.0,
            )));
        }
        Ok(collision_exclusions::resolve_world_movement(
            &mut self.movement_collisions(),
            &self.player.collision_exclusions,
            MovementRequest {
                entity: self.entity_identity(),
                context: self.context(),
                bounds,
                movement,
                max_step,
                on_ground: self.player.ground.on_ground,
                candidate_budget: 1_000_000,
            },
        )?)
    }

    /// `LocalPlayer.move`: the move, then `updateAutoJump` with the float
    /// horizontal displacement. The gate is this invocation's (arismoko/horizon#2414), armed
    /// here before the move's own handling, no-physics included.
    pub fn move_self(&mut self, gate: &mut MoveGate, movement: Vec3) -> Result<()> {
        crate::move_gate::arm(
            gate,
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            MoverType::SelfMovement,
            movement,
        );
        if gate.skipped() {
            return Ok(());
        }
        self.move_local(MoverType::SelfMovement, gate.delta())
    }

    pub(super) fn move_local(&mut self, mover: MoverType, delta: Vec3) -> Result<()> {
        let before = self.player.position;
        entity_move::move_entity(self, mover, delta)?;
        let dx = (self.player.position.x - before.x) as f32;
        let dz = (self.player.position.z - before.z) as f32;
        self.update_auto_jump(dx, dz)
    }
}

impl MotionWorld<'_, '_, '_> {
    /// `Entity.touchingUnloadedChunk`: the player's box inflated by one
    /// block reaches a chunk with no resident column here.
    pub(super) fn touching_unloaded_chunk(&mut self) -> Result<bool> {
        let half = f64::from(self.player.dimensions.width) / 2.0 + 1.0;
        let at = self.player.position;
        let section = |v: f64| (v as i32) >> 4;
        let (x0, x1) = (
            section((at.x - half).floor()),
            section((at.x + half).ceil()),
        );
        let (z0, z1) = (
            section((at.z - half).floor()),
            section((at.z + half).ceil()),
        );
        Ok(!(x0..=x1).all(|x| (z0..=z1).all(|z| self.scene.visible_chunk(x, z).is_some())))
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage` for the player: the
    /// move's drop accumulates (in double) and scales by the fluids
    /// multiplier, then the landing check runs (`ServerPlayer`'s smash
    /// particles first, then `LivingEntity`'s and the base handling). Since
    /// 26.4 this runs from `applyEffectsFromBlocks`, not from `Entity.move`;
    /// a server's player still gets it per client move from `guest_body`.
    pub fn check_fall_damage(
        &mut self,
        dy: f64,
        grounded: bool,
        state: BlockStateId,
        position: BlockPos,
    ) -> Result<()> {
        // LivingEntity.aiStep: Slow Falling and Levitation reset the fall
        // distance every tick, so landing under either does not hurt.
        if self.player.status.slow_falling || self.player.status.levitation.is_some() {
            self.player.fall_distance = 0.0;
        }
        horizon_world::fall_damage::accumulate_fall_distance(self, dy)?;
        // LivingEntity.checkFallDamage: a landing runs onChangedBlock.
        if grounded && self.player.fall_distance > 0.0 {
            self.player.location_effects.landed = true;
        }
        if self.player.spawn_extra_particles_on_fall && grounded && self.player.fall_distance > 0.0
        {
            self.player.events.push(MotionEvent::SmashLanding {
                state,
                position,
                fall_distance: self.player.fall_distance,
            });
            self.player.spawn_extra_particles_on_fall = false;
        }
        self.player.events.push(MotionEvent::Landing {
            dy,
            grounded,
            state,
            position,
        });
        horizon_world::living_landing::check_living_fall_damage(self, grounded, state, position)
    }
}
