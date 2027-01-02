//! `LivingEntity::travel` (air, fluid, flying, fall-flying), gravity, friction, jumping,
//! and walk animation updates.
use super::*;

impl Mob {
    /// LivingEntity.getFrictionInfluencedSpeed.
    fn friction_speed(&self, w: &MobWorld, friction: f32) -> f32 {
        if self.on_ground {
            let speed = self.speed(w);
            if friction > 0.6 {
                speed * (0.216_000_02 / (friction * friction * friction))
            } else {
                speed
            }
        } else {
            self.flying_speed(w.loop_context)
        }
    }
    /// `LivingEntity.getSpeed`, through the `living_speed` hook.
    fn speed(&self, w: &MobWorld) -> f32 {
        let mut speed = self.ai.speed;
        let view = crate::health::LiveEntityView::mob(self, Some(w.attributes));
        crate::motion::native_living_speed(
            w.loop_context,
            self.id,
            &self.kind.id,
            &view,
            &mut speed,
        );
        speed
    }
    /// `LivingEntity.getFlyingSpeed`, through the `living_flying_speed` hook.
    pub(super) fn flying_speed(
        &self,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> f32 {
        let mut speed = if super::super::equine::controlled(self) {
            self.ai.speed * 0.1
        } else {
            0.02
        };
        let view = crate::health::LiveEntityView::mob(self, context.attributes());
        crate::motion::native_living_flying_speed(
            context,
            self.id,
            &self.kind.id,
            &view,
            &mut speed,
        );
        speed
    }
    /// `LivingEntity.getEffectiveGravity`: the gravity, floored to 0.01 while a
    /// Slow Falling mob is on its way down.
    pub fn effective_gravity(&self) -> f64 {
        self.with_slow_falling(self.gravity())
    }
    pub(in crate::mobs) fn effective_gravity_in(&self, w: &MobWorld) -> f64 {
        self.with_slow_falling(self.gravity_in(w.attributes))
    }
    fn with_slow_falling(&self, gravity: f64) -> f64 {
        if self.velocity.y <= 0.0 && self.has_effect("minecraft:slow_falling") && !gravity.is_nan()
        {
            gravity.min(0.01)
        } else {
            gravity
        }
    }
    /// `Entity.getGravity` with the attributes already in memory.
    pub fn gravity(&self) -> f64 {
        self.get_gravity()
    }
    /// The world's attribute catalog also lets the first move after loading
    /// or rebuilding the map pick up a saved base and the mob's modifiers.
    pub fn gravity_in(&self, catalog: &Arc<Catalog>) -> f64 {
        if !self.no_gravity && self.extra.live.built().is_none() {
            // live_attribute builds nothing when gravity has its type default.
            let _ = self.live_attribute(catalog, "minecraft:gravity", self.kind.gravity);
        }
        self.gravity()
    }
    /// LivingEntity.travel.
    pub fn travel(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        mut input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        // Camel.travel: on the ground, a camel that sits or changes pose keeps
        // the vertical part of its motion and drops the horizontal input.
        if super::super::camel::is_camel(self.species())
            && self.on_ground
            && super::super::camel::refuse_to_move(self)
        {
            let vertical = Vec3::new(0.0, 1.0, 0.0);
            self.velocity = self.velocity.multiply(vertical);
            input = input.multiply(vertical);
        }
        if super::super::ai::custom_travel(self, w, level, input, events) {
            return;
        }
        if self.kind.flags.flying {
            return self.travel_flying(w, level, input, events);
        }
        // shouldTravelInFluid: not where the fluid at its feet holds it up.
        let (x, y, z) = (
            self.position.x.floor_i32(),
            self.position.y.floor_i32(),
            self.position.z.floor_i32(),
        );
        let stands_on_fluid = self.kind.flags.lava_walker && w.fluid(x, y, z) == Fluid::Lava;
        let in_fluid = self.is_in_liquid() || self.fluids.modded.is_some();
        if in_fluid && self.affected_by_fluids() && !stands_on_fluid {
            self.travel_in_fluid(w, level, input, events);
        } else if self.extra.fall_flying {
            self.travel_fall_flying(w, level, input, events);
        } else {
            self.travel_in_air(w, level, input, events);
        }
    }
    /// `LivingEntity.travelFallFlying`: use the mob's existing authoritative move
    /// and damage routes, with the shared `updateFallFlyingMovement` arithmetic.
    fn travel_fall_flying(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        if self.on_climbable(w) {
            self.travel_in_air(w, level, input, events);
            self.extra.fall_flying = false;
            return;
        }
        let before = (self.velocity.x * self.velocity.x + self.velocity.z * self.velocity.z).sqrt();
        self.velocity = crate::motion::fall_flying_movement(
            self.extra.movement_trig,
            self.velocity,
            self.head_pitch,
            self.yaw,
            self.effective_gravity_in(w),
        );
        self.do_move(w, level, events, &mut MoveGate::new());
        if self.horizontal_collision {
            let damage = ((before
                - (self.velocity.x * self.velocity.x + self.velocity.z * self.velocity.z).sqrt())
                * 10.0
                - 3.0) as f32;
            if damage > 0.0 {
                let monster = super::super::ai::is_monster(self.species());
                let sound = match (monster, damage as i32 > 4) {
                    (true, true) => "entity.hostile.big_fall",
                    (true, false) => "entity.hostile.small_fall",
                    (false, true) => "entity.generic.big_fall",
                    (false, false) => "entity.generic.small_fall",
                };
                if !self.silent {
                    events.push(self.played_sound(sound, 1.0, 1.0));
                }
                self.damage(
                    level,
                    damage,
                    super::super::Damage::of(super::super::DamageKind::FlyIntoWall),
                );
            }
        }
    }
    /// LivingEntity.travelFlying: no gravity, `0.91F` drag in the air,
    /// `0.8F` in water and 0.5 in lava. A happy ghast swims as fast as it
    /// flies (`HappyGhast.travel`, at its `flying_speed` attribute); the others
    /// at 0.02.
    fn travel_flying(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let (fluid_speed, air_speed) = if self.species() == super::super::Species::HappyGhast {
            let speed = super::super::happy_ghast::travel_speed(self);
            (speed, speed)
        } else {
            (0.02, self.kind.air_speed)
        };
        self.travel_flying_speeds(w, level, input, events, fluid_speed, fluid_speed, air_speed);
    }
    /// `LivingEntity.travelFlying(input, waterSpeed, lavaSpeed, airSpeed)`:
    /// the speeds vary per mob (an allay flies at the speed its move control
    /// set, `Allay.travel`).
    pub fn travel_flying_speeds(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
        water_speed: f32,
        lava_speed: f32,
        air_speed: f32,
    ) {
        let (speed, drag) = if self.moves_as_in_water() {
            (water_speed, f64::from(0.8_f32))
        } else if self.fluids.in_lava {
            (lava_speed, 0.5)
        } else {
            (air_speed, f64::from(0.91_f32))
        };
        self.move_relative(speed, input);
        self.do_move(w, level, events, &mut MoveGate::new());
        self.velocity = Vec3::new(
            self.velocity.x * drag,
            self.velocity.y * drag,
            self.velocity.z * drag,
        );
    }
    pub(super) fn block_friction(&self, w: &MobWorld) -> f32 {
        // Entity.getBlockPosBelowThatAffectsMyMovement: `Entity.getOnPos(0.500001F)`,
        // which is the supporting block's column, not the mob's own.
        self.friction_at(w, self.movement_affecting_pos(w))
    }
    /// The friction of the block at `[x, y, z]` under the mob, as the block's parts answer
    /// (`IBlockExtension.getFriction`).
    pub(in crate::mobs) fn friction_at(&self, w: &MobWorld, [x, y, z]: [i32; 3]) -> f32 {
        crate::motion::block_friction(
            w.loop_context,
            self.id,
            &self.kind.id,
            w.world,
            w.facts,
            BlockPos::new(x, y, z),
        )
    }
    /// `getAttributeValue(Attributes.FRICTION_MODIFIER)`: the mob's own
    /// attribute map (`/attribute`, and the body archetype modifiers a sulfur
    /// cube carries there), else the body archetype's factor, else the
    /// type's 1. The map sanitizes to the attribute's 0..2048 range.
    fn friction_modifier(&self) -> f32 {
        let archetype = super::super::sulfur_cube::physics(self).map(|a| a.friction_modifier);
        let Some(map) = self.extra.armor_attributes.as_deref() else {
            return archetype.unwrap_or(1.0);
        };
        let Some(instance) = map
            .catalog()
            .id("minecraft:friction_modifier")
            .and_then(|key| map.instance(key))
        else {
            return archetype.unwrap_or(1.0);
        };
        let instance = instance.clone();
        instance.value() as f32
    }
    /// `LivingEntity.maxUpStep`: `(float)getAttributeValue(STEP_HEIGHT)`, at
    /// least 1 while a player controls the mob (`getControllingPassenger()
    /// instanceof Player`); `SulfurCube.maxUpStep`: 0 while it holds a body.
    /// The attribute is the live map's (`/attribute`, the save, a mod's and the
    /// worn items' modifiers); a mob whose map is not built and holds nothing of
    /// it has its type's default, read without building the map.
    pub fn max_up_step(
        &self,
        catalog: &std::sync::Arc<horizon_world::attributes::entity::Catalog>,
    ) -> f32 {
        const STEP_HEIGHT: &str = "minecraft:step_height";
        if self.species() == super::super::Species::SulfurCube
            && super::super::sulfur_cube::has_body(self)
        {
            return 0.0;
        }
        let live = &self.extra.live;
        let value = if live.built().is_some() || live.holds(STEP_HEIGHT) {
            live.read(
                catalog,
                &self.kind.id,
                STEP_HEIGHT,
                horizon_world::attribute_map::ValueKind::Computed,
                || {
                    crate::entity_nbt::attribute_entries(self)
                        .into_iter()
                        .map(|(_, entry)| entry)
                        .collect()
                },
            )
            .unwrap_or(self.kind.step_height)
        } else {
            self.kind.step_height
        };
        let step = value as f32;
        // `Math.max(float, float)`: the attribute is sanitized, never NaN.
        if super::super::equine::controlled(self) {
            step.max(1.0)
        } else {
            step
        }
    }
    /// `getAttributeValue(BOUNCINESS)`.
    pub(super) fn entity_bounciness(&self) -> f64 {
        super::super::sulfur_cube::physics(self)
            .map_or(0.0, |a| f64::from(a.bounciness.clamp(0.0, 1.0)))
    }
    /// `LivingEntity.computeModifiedFriction`.
    fn modified_friction(friction: f32, modifier: f32) -> f32 {
        (1.0 - (1.0 - friction) * modifier).clamp(0.0, 1.0)
    }
    /// `LivingEntity.getAirDrag`: what vertical air drag a bounce applies.
    pub(super) fn air_drag(&self) -> f32 {
        let base = if self.kind.flags.omnidirectional {
            0.91
        } else {
            0.98
        };
        Self::modified_friction(base, self.air_drag_modifier())
    }
    /// `getAttributeValue(AIR_DRAG_MODIFIER)`.
    fn air_drag_modifier(&self) -> f32 {
        super::super::sulfur_cube::physics(self)
            .map_or(1.0, |a| a.air_drag_modifier.clamp(0.0, 2048.0))
    }
    /// `LivingEntity.handleOnClimbable` for a mob, which is never a `Player`
    /// that holds still on a ladder: the move across clamped to 0.15 either
    /// way and the fall to 0.15, both the float 0.15F (`Mth.clamp`,
    /// `Math.max`, which keep a NaN).
    pub(super) fn climbable_velocity(v: Vec3) -> Vec3 {
        let limit = f64::from(0.15f32);
        let y = if v.y.is_nan() { v.y } else { v.y.max(-limit) };
        Vec3::new(v.x.clamp(-limit, limit), y, v.z.clamp(-limit, limit))
    }
    pub(super) fn travel_in_air(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let friction = if self.on_ground {
            // FRICTION_MODIFIER scales the block's slipperiness.
            let modifier = self.friction_modifier();
            Self::modified_friction(self.block_friction(w), modifier)
        } else {
            1.0
        };
        let speed = self.friction_speed(w, friction);
        self.move_relative(speed, input);
        // LivingEntity.handleRelativeFrictionAndCalculateMovement:
        // handleOnClimbable, the move, then the climb up a wall.
        // When the velocity is already inside the climb limits (bit for bit)
        // and no fall is accumulated, `handleOnClimbable` would only rewrite
        // the same values, so the block at the feet is not read at all.
        let clamped = Self::climbable_velocity(self.velocity);
        if (self.fall_distance.to_bits() != 0
            || clamped.components().map(f64::to_bits)
                != self.velocity.components().map(f64::to_bits))
            && self.on_climbable(w)
        {
            self.fall_distance = 0.0;
            self.velocity = clamped;
        }
        self.do_move(w, level, events, &mut MoveGate::new());
        let mut movement = self.velocity;
        if (self.horizontal_collision || self.ai.jumping) && self.on_climbable(w) {
            movement.y = 0.2;
        }
        // LivingEntity.travelInAir: levitation lifts by its amplifier.
        if let Some(&super::super::StoredEffect { amplifier: amp, .. }) = self
            .extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:levitation")
        {
            movement.y += (0.05 * f64::from(amp + 1) - movement.y) * 0.2;
        } else {
            movement = crate::entity_rules::velocity_with_gravity(
                w.loop_context,
                self.id,
                &self.kind.id,
                self.position,
                movement,
                self.effective_gravity_in(w),
            );
        }
        // LivingEntity.shouldDiscardFriction (a breeze's, a frog's or a goat's
        // long jump).
        if super::super::breeze::discards_friction(self)
            || self.extra.frog.discard_friction
            || self.extra.goat.discard_friction
        {
            self.velocity = movement;
            return;
        }
        let air_drag_modifier = self.air_drag_modifier();
        let drag = Self::modified_friction(0.91, air_drag_modifier);
        let f = friction * drag;
        let vertical = if self.kind.flags.omnidirectional {
            drag
        } else {
            Self::modified_friction(0.98, air_drag_modifier)
        };
        self.velocity = Vec3::new(
            movement.x * f64::from(f),
            movement.y * f64::from(vertical),
            movement.z * f64::from(f),
        );
    }
    fn travel_in_fluid(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        input: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let falling = self.velocity.y <= 0.0;
        let old_y = self.position.y;
        let gravity = self.effective_gravity_in(w);
        if self.moves_as_in_water() {
            let mut slow = if self.extra.sprinting {
                0.9
            } else {
                self.kind.water_slowdown
            };
            let mut speed = 0.02f32;
            // `getAttributeValue(WATER_MOVEMENT_EFFICIENCY)`: Depth Strider
            // boots add theirs (horizon-rust/horizon#20780).
            let mut efficiency = self.live_attribute(
                w.attributes,
                "minecraft:water_movement_efficiency",
                self.kind.water_efficiency,
            ) as f32;
            if !self.on_ground {
                efficiency *= 0.5;
            }
            if efficiency > 0.0 {
                slow += (0.546_000_06 - slow) * efficiency;
                speed += (self.speed(w) - speed) * efficiency;
            }
            self.move_relative(speed, input);
            self.do_move(w, level, events, &mut MoveGate::new());
            let mut m = self.velocity;
            // LivingEntity.travelInWater: `horizontalCollision && onClimbable()`,
            // a ladder or scaffolding under water as well as a climbing spider.
            if self.horizontal_collision && self.on_climbable(w) {
                m.y = 0.2;
            }
            m = Vec3::new(
                m.x * f64::from(slow),
                m.y * f64::from(0.8_f32),
                m.z * f64::from(slow),
            );
            self.velocity = fluid_falling(gravity, falling, self.extra.sprinting, m);
        } else {
            self.move_relative(0.02, input);
            self.do_move(w, level, events, &mut MoveGate::new());
            // `isFluidDeepEnoughToSwim`: shallow unless lava exceeds the threshold.
            // NaN lava height counts as shallow, so this is not `<=`.
            #[allow(clippy::neg_cmp_op_on_partial_ord)]
            let shallow = !(self.fluids.lava > self.fluid_jump_threshold());
            if shallow {
                self.velocity = Vec3::new(
                    self.velocity.x * 0.5,
                    self.velocity.y * f64::from(0.8_f32),
                    self.velocity.z * 0.5,
                );
                self.velocity =
                    fluid_falling(gravity, falling, self.extra.sprinting, self.velocity);
            } else {
                self.velocity = Vec3::new(
                    self.velocity.x * 0.5,
                    self.velocity.y * 0.5,
                    self.velocity.z * 0.5,
                );
            }
            // `addDeltaMovement(0, -gravity / 4, 0)`: dropped when non-finite (26.4).
            if gravity != 0.0 && (gravity / 4.0).is_finite() {
                self.velocity.y -= gravity / 4.0;
            }
        }
        // jumpOutOfFluid (26.4 gates it on jumping, swimming or a controlling
        // passenger): Entity.isFree wants the box dry and clear of the
        // entities a mob collides with (canBeCollidedWith: living shulkers).
        let m = self.velocity;
        let ahead = self.bounds().move_by(Vec3::new(
            m.x,
            m.y + f64::from(0.6_f32) - self.position.y + old_y,
            m.z,
        ));
        let wide = ahead.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        if (self.ai.jumping
            || self.fluids_swimming()
            || self.rider.is_some()
            || self.extra.rider.is_some())
            && self.horizontal_collision
            && w.no_collision(ahead)
            && !w.contains_any_liquid(ahead)
            && !w.others_near(wide).any(|s| {
                s.id != self.id
                    && s.alive
                    && s.species == super::super::Species::Shulker
                    && s.bounds.intersects(wide)
            })
        {
            self.velocity.y = f64::from(0.3_f32);
        }
        // `LivingEntity.travelInFluid` ends with
        // `floatInLiquidWhileRidden(FluidTags.ENTITY_FLOATABLE)`: a mount with
        // a passenger that is in `minecraft:can_float_while_ridden` and deeper
        // in the water than its jump threshold rises 0.04 a tick, which is
        // what keeps a ridden horse and its rider afloat.
        if (self.rider.is_some() || self.extra.rider.is_some())
            && w.entity_type_is("minecraft:can_float_while_ridden", &self.kind.id)
            && self.fluids.water > self.fluid_jump_threshold()
        {
            self.velocity.y += f64::from(0.04_f32);
        }
    }
    /// The jump part of LivingEntity.aiStep.
    pub fn handle_jumping(&mut self, w: &MobWorld) {
        if self.ai.jumping && self.affected_by_fluids() {
            let (fluid_height, in_water_with_height) = if self.fluids.in_lava {
                (self.fluids.lava, false)
            } else {
                // A mod fluid that `can_swim` lifts a jumping mob as water does.
                let swim = self.swim_height();
                let height = self.fluids.water.max(swim);
                (height, (self.fluids.in_water || swim > 0.0) && height > 0.0)
            };
            let threshold = self.fluid_jump_threshold();
            if !in_water_with_height || self.on_ground && fluid_height <= threshold {
                if !self.fluids.in_lava || self.on_ground && self.fluids.lava <= threshold {
                    if (self.on_ground || in_water_with_height && fluid_height <= threshold)
                        && self.ai.no_jump_delay == 0
                    {
                        self.jump_from_ground(w);
                        self.ai.no_jump_delay = 10;
                    }
                } else {
                    self.jump_in_liquid(true);
                }
            } else {
                self.jump_in_liquid(false);
            }
        } else {
            self.ai.no_jump_delay = 0;
        }
    }
    /// Mob.jumpInLiquid: floaters rise 0.04 per tick, others 0.3; bees 0.01.
    /// A magma cube in lava rises to `0.22 + size * 0.05` instead
    /// (`MagmaCube.jumpInLiquid`).
    fn jump_in_liquid(&mut self, lava: bool) {
        if lava && self.species() == super::super::Species::MagmaCube {
            self.velocity.y = f64::from(0.22_f32 + self.extra.size as f32 * 0.05);
            self.needs_sync = true;
            return;
        }
        self.velocity.y += if self.species() == super::super::Species::Bee {
            0.01
        } else if self.ai.nav.can_float {
            // LivingEntity.jumpInLiquid adds 0.04F.
            f64::from(0.04_f32)
        } else {
            0.3
        };
    }
    pub fn jump_from_ground(&mut self, w: &MobWorld) {
        // LivingEntity.jumpFromGround (and the rabbit's and cubes' own,
        // which call it or do the same): needsSync.
        self.needs_sync = true;
        if self.species() == super::super::Species::Rabbit {
            super::super::rabbit::jump(self, w);
            crate::motion::fire_living_jump(w.loop_context, self.id, &self.kind.id, self.velocity);
            return;
        }
        if matches!(
            self.species(),
            super::super::Species::Slime
                | super::super::Species::MagmaCube
                | super::super::Species::SulfurCube
        ) {
            super::super::cube::jump(self, w);
            crate::motion::fire_living_jump(w.loop_context, self.id, &self.kind.id, self.velocity);
            return;
        }
        let power = self.jump_power(w);
        if power > 1.0e-5 {
            self.velocity.y = f64::from(power).max(self.velocity.y);
            // A sprint jump (a dashing cat or ocelot) adds 0.2 along its yaw.
            if self.extra.sprinting {
                let (sin, cos) = self.extra.movement_trig.sin_cos(self.yaw);
                self.velocity.x += f64::from(-sin) * 0.2;
                self.velocity.z += f64::from(cos) * 0.2;
            }
        }
        // Sniffer.jumpFromGround: a hop the move control asked for, taken from
        // nearly standing still, carries a tenth of a block forward.
        if self.species() == super::super::Species::Sniffer
            && self.ai.mov.speed_modifier > 0.0
            && self.velocity.horizontal_distance_squared() < 0.01
        {
            self.move_relative(0.1, Vec3::new(0.0, 0.0, 1.0));
        }
        crate::motion::fire_living_jump(w.loop_context, self.id, &self.kind.id, self.velocity);
    }
    /// `LivingEntity.getJumpPower`: the jump power with a multiplier of 1.0.
    pub fn jump_power(&self, w: &MobWorld) -> f32 {
        self.jump_power_with(w, 1.0)
    }
    /// `LivingEntity.getJumpPower(float multiplier)`
    pub fn jump_power_with(&self, w: &MobWorld, multiplier: f32) -> f32 {
        let mut power = self.jump_power_with_factor(multiplier, self.block_jump_factor(w));
        let view = crate::health::LiveEntityView::mob(self, Some(w.attributes));
        crate::motion::native_living_jump_power(
            w.loop_context,
            self.id,
            &self.kind.id,
            &view,
            &mut power,
        );
        power
    }
    /// `getJumpPower(multiplier)` with `Entity.getBlockJumpFactor` already read:
    /// a caller that has no world around the mob reads 1.0, the factor of air.
    pub fn jump_power_with_factor(&self, multiplier: f32, block_jump_factor: f32) -> f32 {
        self.attrs.jump_strength as f32 * multiplier * block_jump_factor + self.jump_boost_power()
    }
    /// `LivingEntity.getJumpBoostPower`: amplifier + 1 times 0.1, or 0.0 without the effect.
    pub fn jump_boost_power(&self) -> f32 {
        self.extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:jump_boost")
            .map_or(0.0, |e| 0.1 * (e.amplifier + 1) as f32)
    }
    /// `Entity.getBlockJumpFactor`: the block the mob stands in, or the one
    /// below that affects movement when the current block has a neutral jump factor of 1.0.
    pub fn block_jump_factor(&self, w: &MobWorld) -> f32 {
        let supporting = self.supporting.map(|[x, y, z]| BlockPos::new(x, y, z));
        crate::motion::block_jump_factor_at(
            w.world,
            w.movement,
            w.loop_context,
            self.position,
            supporting,
        )
    }
    /// LivingEntity.updateWalkAnimation (client calculateEntityAnimation).
    pub fn update_walk_animation(&mut self) {
        let dy = if self.kind.flags.omnidirectional {
            self.position.y - self.previous.y
        } else {
            0.0
        };
        let dx = self.position.x - self.previous.x;
        let dz = self.position.z - self.previous.z;
        let distance = (dx * dx + dy * dy + dz * dz).sqrt() as f32;
        self.previous_limb_speed = self.limb_speed;
        if self.alive() {
            let (target, factor) = match self.species() {
                // Creaking.updateWalkAnimation walks the model faster.
                super::super::Species::Creaking => ((distance * 25.0).min(3.0), 0.4),
                super::super::Species::Frog => {
                    (super::super::frog::walk_target(self, distance), 0.4)
                }
                s if super::super::camel::is_camel(s) => {
                    super::super::camel::walk_target(self, distance)
                }
                _ => ((distance * 4.0).min(1.0), 0.4),
            };
            self.limb_speed += (target - self.limb_speed) * factor;
            self.limb_position += self.limb_speed;
        } else {
            self.limb_speed = 0.0;
        }
    }
}

/// LivingEntity.getFluidFallingAdjustedMovement.
fn fluid_falling(gravity: f64, falling: bool, sprinting: bool, m: Vec3) -> Vec3 {
    if gravity != 0.0 && !sprinting {
        let y = if falling && (m.y - 0.005).abs() >= 0.003 && (m.y - gravity / 16.0).abs() < 0.003 {
            -0.003
        } else {
            m.y - gravity / 16.0
        };
        Vec3::new(m.x, y, m.z)
    } else {
        m
    }
}
