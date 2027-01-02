use super::*;

impl MotionWorld<'_, '_, '_> {
    /// `LocalPlayer.aiStep` and the travel it ends with; `sprint` is the
    /// sprint phase.
    pub(super) fn local_tick(
        &mut self,
        keys: crate::sprint::Keys,
        linear_stick: bool,
        sprint: impl FnOnce(&mut Self, crate::sprint::Keys, bool) -> Result<()>,
    ) -> Result<()> {
        // The base tick (fluids, swimming) precedes LocalPlayer.aiStep.
        self.player.health.advance_clock();
        self.fluid_base_tick()?;
        self.update_local_crouching()?;
        let mut keys = keys;
        // LocalPlayer.aiStep: a pending auto-jump presses jump for this tick
        // (input.makeJump) and keeps the jump from toggling flight.
        self.player.was_auto_jump = self.player.auto_jump_time > 0;
        if self.player.was_auto_jump {
            self.player.auto_jump_time -= 1;
            keys.jump = true;
        }
        let in_water = self.touching_swimmable_fluid();
        sprint(self, keys, in_water)?;
        self.player.shift_key_down = keys.shift;
        let direction = keys.direction();
        self.player.move_vector = direction;
        let sneak = if direction[0] * direction[0] + direction[1] * direction[1] != 0.0
            && self.player.moving_slowly_in(in_water)
        {
            Some(self.player.attribute("minecraft:sneaking_speed")? as f32)
        } else {
            None
        };
        let modified = if linear_stick {
            crate::input::modify_input_linear(direction, self.player.item_use_speed, sneak)
        } else {
            crate::input::modify_input(direction, self.player.item_use_speed, sneak)
        };
        self.player.applied_input = modified;
        self.simulation_tick_with_fluids(modified, keys.jump)
    }
    pub fn check_movement_statistics(&mut self, delta: Vec3) -> Result<()> {
        movement_statistics::check(self, delta)
    }
    pub(super) fn dry_tick(&mut self, input: TickInput) -> Result<()> {
        if self.player.no_jump_delay > 0 {
            self.player.no_jump_delay -= 1;
        }
        // LivingEntity.aiStep: Slow Falling and Levitation reset the fall
        // distance every tick, before travel, so landing under either does
        // not hurt -- outside the move's fall check too, which an
        // unloaded-chunk edge skips whole.
        if self.player.status.slow_falling || self.player.status.levitation.is_some() {
            self.player.fall_distance = 0.0;
        }
        self.player.drop_tiny_velocity();
        let mut input = match input {
            TickInput::Living(v) => Vec3::new(
                f64::from(v[0] * 0.98),
                f64::from(v[1]),
                f64::from(v[2] * 0.98),
            ),
            TickInput::PreparedLocal { direction, jumping } => {
                self.player.jumping = jumping;
                Vec3::new(f64::from(direction[0]), 0.0, f64::from(direction[1]))
            }
        };
        if self.player.health.dead_or_dying() {
            self.player.jumping = false;
            input.x = 0.0;
            input.z = 0.0;
        }
        self.jump_phase()?;
        let before_travel = self.player.bounds();
        self.player_travel(input)?;
        if self.player.block_effects {
            self.apply_effects_from_blocks()?;
        }
        if !self.player.client_side {
            self.server_freezing()?;
        }
        self.update_soul_speed_block()?;
        if self.player.auto_spin_attack_ticks > 0 {
            self.player.auto_spin_attack_ticks -= 1;
            self.check_auto_spin_attack(before_travel);
        }
        Ok(())
    }
    /// Refresh whether the player stands on a soul speed block, for the
    /// `location_changed` enchantment effects (a server's player too, whose
    /// client does the walking).
    pub fn update_soul_speed_block(&mut self) -> Result<()> {
        self.player.location_effects.on_soul_speed_block = self.on_soul_speed_block()?;
        Ok(())
    }
    /// `MovementAffectedByPredicate` for `#minecraft:soul_speed_blocks`.
    pub(super) fn on_soul_speed_block(&mut self) -> Result<bool> {
        let on = self.support(movement_support::MOVEMENT_SUPPORT_OFFSET)?;
        Ok(self
            .assets
            .registry
            .state(self.block(on))
            .is_some_and(|s| self.resources.soul_speed_blocks.contains(&s.name)))
    }
    /// Player.travel: swim steering, then LivingEntity.travel (fluids first,
    /// then gliding, then air), keeping 0.6 of the vertical speed while flying.
    pub(super) fn player_travel(&mut self, input: Vec3) -> Result<()> {
        // The player's one physical move this tick goes through the move gate
        // (arismoko/horizon#2414): whichever travel branch runs, `move_self` arms the gate it
        // receives here.
        let mut gate = MoveGate::new();
        // `Player.travel`: a passenger takes the living travel only — no
        // swim steering and no flying keep below.
        let passenger = self.player.is_passenger;
        if !passenger && self.player.swimming {
            let look_y = self
                .player
                .movement_trig
                .view_vector(self.player.pitch, self.player.yaw)
                .y;
            let near_surface = BlockPos::containing(Vec3::new(
                self.player.position.x,
                self.player.position.y + 1.0 - 0.1,
                self.player.position.z,
            ));
            if look_y <= 0.0
                || self.player.jumping
                || self.fluid_at(near_surface).kind() != horizon_world::fluid::FluidKind::Empty
            {
                let blend = if look_y < -0.2 { 0.085 } else { 0.06 };
                // addDeltaMovement(0, (lookY - y) * blend, 0): a nonfinite
                // delta or sum leaves the velocity standing.
                let v = self.player.velocity;
                let delta = Vec3::new(0.0, (look_y - v.y) * blend, 0.0);
                let sum = Vec3::new(v.x + delta.x, v.y + delta.y, v.z + delta.z);
                if delta.is_finite() && sum.is_finite() {
                    self.player.velocity = sum;
                }
            }
        }
        let flying_y = (!passenger && self.player.flying).then_some(self.player.velocity.y);
        self.living_travel(&mut gate, input)?;
        if let Some(y) = flying_y {
            self.player.velocity.y = y * 0.6;
        }
        Ok(())
    }
    /// `LivingEntity.travel`: passengers take this path directly, without
    /// `Player.travel`'s swimming steering or creative-flight velocity keep.
    pub(super) fn living_travel(&mut self, gate: &mut MoveGate, input: Vec3) -> Result<()> {
        if !self.player.flying
            && (self.player.fluids.was_touching_water
                || self.player.is_in_lava()
                || self.player.mod_fluid().is_some())
        {
            horizon_world::living_fluid::travel_in_fluid(self, gate, input)?;
        } else if self.player.fall_flying {
            // LivingEntity.travelFallFlying: on a climbable the glide ends and
            // the player moves like in the air.
            if self.climbable()? {
                self.travel_in_air(gate, input)?;
                self.player.fall_flying = false;
            } else {
                self.travel_fall_flying(gate)?;
            }
        } else {
            self.travel_in_air(gate, input)?;
        }
        Ok(())
    }
    /// `LivingEntity.checkAutoSpinAttack`: the first living entity in the
    /// box swept this tick takes the hit and ends the spin, bouncing the
    /// player back at a fifth of its speed; a wall ends it too.
    pub(super) fn check_auto_spin_attack(&mut self, before: Aabb) {
        let swept = before.union_bounds(self.player.bounds());
        let p = &mut self.player;
        if let Some(&(id, _)) = p.spin_targets.iter().find(|(_, b)| b.intersects(swept)) {
            p.spin_hit = Some(id);
            p.auto_spin_attack_ticks = 0;
            p.velocity = p.velocity.scale(-0.2);
        } else if p.collision.horizontal {
            p.auto_spin_attack_ticks = 0;
        }
    }
    /// `hurtServer(damageSources().freeze(), hasEffect(FREEZING) ? 1.5 : 1)`
    /// for a fully frozen player.
    pub(super) fn freeze_damage(&mut self) -> Result<()> {
        let id = self
            .resources
            .health
            .damage
            .id("minecraft:freeze")
            .ok_or("missing freeze damage type")?;
        // LivingEntity.aiStep: the freezing effect makes freeze damage 1.5.
        let amount = if self.player.status.freezing {
            1.5
        } else {
            1.0
        };
        self.player.events.push(MotionEvent::Health(
            crate::health::HealthEvent::FreezeDamage(amount),
        ));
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
            amount,
        )?;
        Ok(())
    }
}
