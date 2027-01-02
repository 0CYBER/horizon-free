//! Player liquid travel and environmental damage over the shared fluid state.
use super::*;
use crate::breathing::{AirStep, Breath};
use horizon_core::jmath::Floor;
use horizon_core::random::RandomSource;
use horizon_world::{
    fluid::FluidKind,
    living_fluid::{LivingFluidWorld, TravelFluidTag},
};
impl MotionWorld<'_, '_, '_> {
    /// Returns whether the hit landed: `Entity.lavaHurt` only broadcasts its
    /// burn sound after a successful `hurtServer`.
    pub(super) fn environment_hurt(&mut self, source: &str, damage: f32) -> Result<bool> {
        if self.player.invulnerable || self.player.spectator {
            return Ok(false);
        }
        // Frost walker's `damage_immunity`: #burn_from_stepping (magma, campfire).
        if self.player.burn_from_stepping_immune
            && matches!(source, "minecraft:hot_floor" | "minecraft:campfire")
        {
            return Ok(false);
        }
        let id = self
            .health
            .damage
            .id(source)
            .ok_or("missing environment damage type")?;
        let rules = self.scene.health_rules;
        let hurt = self.player.hurt(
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
            damage,
        )?;
        Ok(hurt)
    }
    pub(super) fn tick_remaining_fire(&mut self) -> Result<()> {
        if self.player.spectator {
            self.player.fire_ticks = 0;
        }
        if self.player.invulnerable && self.player.fire_ticks > 1 {
            self.player.fire_ticks = 1;
        }
        if self.player.fire_ticks > 0 {
            if self.player.fire_ticks % 20 == 0 && !self.player.is_in_lava() {
                self.environment_hurt("minecraft:on_fire", 1.0)?;
            }
            self.player.fire_ticks -= 1;
        }
        if self.player.in_extinguishing_fluid() {
            self.player.fire_ticks = self.player.fire_ticks.min(0);
        }
        Ok(())
    }
    /// `LivingEntity.baseTick`'s air supply and drowning, then lava.
    pub fn tick_environment_damage(&mut self) -> Result<()> {
        // `baseTick` runs the air behind `level() instanceof ServerLevel`: a client's copy of
        // the player keeps the synced air (`DATA_AIR_SUPPLY`), and the server sends the
        // drowning damage and bubbles (`EntityEvent.DROWN_PARTICLES`).
        if !self.player.client_side {
            let step = self.decide_air()?;
            self.apply_air(step, step.breath)?;
        }
        self.tick_lava_damage()
    }
    /// Lava contact and burn damage from `LivingEntity.baseTick`.
    pub fn tick_lava_damage(&mut self) -> Result<()> {
        if self.player.is_in_lava() {
            self.player.ignite_for_ticks(300)?;
            if self.environment_hurt("minecraft:lava", 4.0)? {
                // Entity.lavaHurt: GENERIC_BURN at 0.4 and
                // 2.0 + random.nextFloat() * 0.4, the entity's own random.
                let pitch = 2.0 + self.player.random.next_float() * 0.4;
                self.player.events.push(MotionEvent::LavaBurn { pitch });
            }
        }
        Ok(())
    }
    /// Decide `LivingEntity.baseTick`'s air update for the server's copy of the player.
    pub fn decide_air(&mut self) -> Result<AirStep> {
        let eye = BlockPos::containing(self.player.position.add_vector(Vec3::new(
            0.0,
            f64::from(self.player.dimensions.eye_height),
            0.0,
        )));
        let bubble_column = self
            .assets
            .registry
            .state(self.block(eye))
            .is_some_and(|state| state.name == "minecraft:bubble_column");
        let drowning_eyes = self.player.is_eye_in_fluid(WATER)
            || self.player.fluids.interaction.eyes_in_drowning_mod_fluid();
        let submerged = drowning_eyes && !bubble_column;
        let drowns = submerged
            && !self.player.breathes_under_water
            && !self.player.status.water_breathing
            && !self.player.status.breath_of_the_nautilus
            && !self.player.invulnerable
            && !self.player.spectator;
        let vanilla = if drowns {
            // decreaseAirSupply's getAttribute: the instance exists from now
            // on, even unmodified.
            let key = self.player.attributes.key("minecraft:oxygen_bonus");
            self.player
                .attributes
                .get_instance(key)
                .map_err(|e| format!("oxygen bonus: {e:?}"))?;
            let oxygen = self
                .player
                .attribute("minecraft:oxygen_bonus")?
                .max(f64::from(self.player.respiration));
            let sparing = oxygen > 0.0 && self.player.random.next_double() >= 1.0 / (oxygen + 1.0);
            Breath {
                can_breathe: false,
                consume: i32::from(!sparing),
                refill: 0,
            }
        } else {
            // The nautilus' breath keeps a submerged player's air as it is.
            let held = submerged
                && self.player.status.breath_of_the_nautilus
                && !self.player.status.water_breathing;
            Breath {
                can_breathe: true,
                consume: 1,
                refill: if held { 0 } else { 4 },
            }
        };
        Ok(AirStep {
            air: self.player.air,
            max_air: 300,
            breath: vanilla,
            own_air: false,
        })
    }
    /// Apply `answer` to a decided [`AirStep`] on the server's copy of the player.
    pub fn apply_air(&mut self, step: AirStep, answer: Breath) -> Result<()> {
        // LivingDrownEvent. A player's getMaxAirSupply is Entity's 300.
        if let Some(drowning) = step.finish(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            &mut self.player.air,
            answer,
            true,
        ) {
            self.player
                .events
                .push(MotionEvent::Drown(drowning.bubbles));
            if let Some(damage) = drowning.damage {
                self.player.events.push(MotionEvent::Health(
                    crate::health::HealthEvent::DrownDamage(damage),
                ));
                self.environment_hurt("minecraft:drown", damage)?;
            }
        }
        Ok(())
    }
    /// What a server's `LivingEntity.baseTick` adds for a player it hosts:
    /// the void (`Entity.checkBelowWorld`, 4 a tick, which creative players
    /// take too) and suffocation (`isInWall`, which the caller decides from
    /// the blocks at the eyes).
    pub fn server_hazards_tick(&mut self, in_wall: bool) -> Result<()> {
        if self.player.position.y < self.scene.below_world_y() {
            let id = self
                .health
                .damage
                .id("minecraft:out_of_world")
                .ok_or("missing environment damage type")?;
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
                4.0,
            )?;
        }
        if in_wall {
            self.environment_hurt("minecraft:in_wall", 1.0)?;
        }
        Ok(())
    }
    pub fn apply_fire_contact(&mut self) -> Result<()> {
        if self.player.spectator {
            self.player.fire_ticks = 0;
            return Ok(());
        }
        let damage = fire_contact(self.scene, &self.assets.registry, self.player.bounds());
        if damage > 0.0 {
            self.player.ticks_frozen = 0;
            if !self.player.in_extinguishing_fluid() {
                let multiplier = self.player.attribute("minecraft:burning_time")?;
                let ticks = ignite_contact(
                    self.player.fire_ticks,
                    true,
                    &mut self.scene.random,
                    multiplier,
                );
                self.player.set_remaining_fire_ticks(ticks);
            }
            self.environment_hurt("minecraft:in_fire", damage)?;
        } else if self.player.fire_ticks <= 0 {
            self.player.fire_ticks = -20;
        }
        Ok(())
    }
}
/// `BaseFireBlock.entityInside` for the player's box (deflated by `1.0E-5`, as in
/// `Entity.checkInsideBlocks`): the most fire damage of the cells it touches,
/// 1 for fire and 2 for soul fire. The player's tick has no block facts, so this
/// reads the names; a mob and an item use [`fire_contact_gated`].
pub(crate) fn fire_contact(
    world: &World,
    registry: &horizon_world::registry::BlockRegistry,
    bounds: Aabb,
) -> f32 {
    let (lo, hi) = crate::block_contact::cells(bounds, 1e-5);
    fire_damage(world, lo, hi, |state| {
        match registry.state(state).map(|s| s.name.as_str()) {
            Some("minecraft:fire") => 1.0,
            Some("minecraft:soul_fire") => 2.0,
            _ => 0.0,
        }
    })
}
/// [`fire_contact`] from the block facts' contact bits, reading no cell when
/// `near` (the box's [`crate::block_contact::contacts_around`]) holds no fire.
pub(crate) fn fire_contact_gated(
    world: &World,
    facts: &crate::blocks::BlockFacts,
    bounds: Aabb,
    near: u16,
) -> f32 {
    use horizon_items::blocks::contact::{FIRE, SOUL_FIRE};
    if near & (FIRE | SOUL_FIRE) == 0 {
        return 0.0;
    }
    let (lo, hi) = crate::block_contact::cells(bounds, 1e-5);
    let contacts = facts.contacts();
    fire_damage(world, lo, hi, |state| {
        match contacts.get(state.0 as usize).copied().unwrap_or(0) {
            bits if bits & FIRE != 0 => 1.0,
            bits if bits & SOUL_FIRE != 0 => 2.0,
            _ => 0.0,
        }
    })
}
fn fire_damage(
    world: &World,
    lo: [i32; 3],
    hi: [i32; 3],
    damage_of: impl Fn(BlockStateId) -> f32,
) -> f32 {
    let mut damage = 0.0f32;
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                damage = damage.max(damage_of(world.block(x, y, z)));
            }
        }
    }
    damage
}
/// `CactusBlock.entityInside`: the box (deflated by `1.0E-5`, as in
/// `Entity.checkInsideBlocks`) touches a cactus; its inside shape is the
/// whole block. No cell is read when `near` (the box's
/// [`crate::block_contact::contacts_around`]) holds no cactus.
#[cfg(test)]
pub(crate) fn cactus_contact(
    world: &World,
    facts: &crate::blocks::BlockFacts,
    bounds: Aabb,
    near: u16,
) -> bool {
    use horizon_items::blocks::contact::CACTUS;
    if near & CACTUS == 0 {
        return false;
    }
    let (lo, hi) = crate::block_contact::cells(bounds, 1e-5);
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                if facts.contact(world.block(x, y, z)) & CACTUS != 0 {
                    return true;
                }
            }
        }
    }
    false
}
impl LivingFluidWorld for MotionWorld<'_, '_, '_> {
    /// A mod fluid that acts on entities moves the player as water does, unless lava is there too.
    fn in_water(&mut self) -> Result<bool> {
        Ok(self.player.fluids.was_touching_water
            || !self.player.is_in_lava() && self.player.mod_fluid().is_some())
    }
    fn sprinting(&mut self) -> Result<bool> {
        Ok(self.player.sprinting)
    }
    fn water_slow_down(&mut self) -> Result<f32> {
        Ok(0.8)
    }
    fn water_movement_efficiency(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:water_movement_efficiency")
    }
    fn dolphins_grace(&mut self) -> Result<bool> {
        Ok(self.player.status.dolphins_grace)
    }
    fn fluid_height(&mut self, tag: TravelFluidTag) -> Result<f64> {
        Ok(self.player.fluid_height(if tag == TravelFluidTag::Lava {
            LAVA
        } else {
            WATER
        }))
    }
    fn fluid_jump_threshold(&mut self) -> Result<f64> {
        Ok(self.player.fluid_jump_threshold())
    }
    fn is_free(&mut self, v: Vec3) -> Result<bool> {
        let b = self.player.bounds().move_by(v);
        Ok(self.no_player_collision(b)? && !self.has_liquid(b)?)
    }
    fn is_vehicle(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn can_float_while_ridden(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn swimming(&mut self) -> Result<bool> {
        Ok(self.player.swimming)
    }
    fn fluid_travel_listened(&self) -> bool {
        crate::native_client_hooks::living_fluid_travel_listened()
    }
    fn edit_fluid_travel(
        &mut self,
        lava_deep: Option<bool>,
        values: &mut horizon_world::living_fluid::FluidTravelValues,
    ) {
        self.edit_player_fluid_travel(lava_deep, values);
    }
}
impl PlayerMotion {
    /// `Entity.getFluidJumpThreshold`: 0.4, or 0 under eyes lower than that.
    pub fn fluid_jump_threshold(&self) -> f64 {
        horizon_world::swimming::fluid_jump_threshold(self.dimensions.eye_height)
    }
}
impl MotionWorld<'_, '_, '_> {
    /// `Player.getBlockSpeedFactor` (#16176): soul sand and honey slow the
    /// player's move only while it neither flies nor glides.
    pub(super) fn player_block_speed_factor(&mut self) -> Result<f32> {
        let efficiency = self.player.attribute("minecraft:movement_efficiency")? as f32;
        let flying = self.player.flying || self.player.fall_flying;
        let location = self.location();
        let context = self.loop_context;
        Ok(movement_support::player_block_speed_factor(
            &mut RegistryMovementWorld {
                properties: &self.resources.blocks,
                world: self,
                edits: &ModBlockFactors(context),
            },
            location,
            flying,
            efficiency,
        )?)
    }
    /// `LivingEntity.aiStep`'s jump phase: rise in water or lava, else jump
    /// from the ground (or from shallow fluid); nothing while flying.
    pub(super) fn jump_phase(&mut self) -> Result<()> {
        if !self.player.jumping || self.player.flying {
            self.player.no_jump_delay = 0;
            return Ok(());
        }
        let in_lava = self.player.is_in_lava();
        // A mod fluid that `can_swim` lifts a jumping player as water does.
        let swim = self.player.mod_fluid().filter(|m| m.rules.can_swim);
        let height = if in_lava {
            self.player.fluid_height(LAVA)
        } else {
            self.player
                .fluid_height(WATER)
                .max(swim.map_or(0.0, |m| m.height))
        };
        let in_water = (self.player.fluids.was_touching_water || swim.is_some()) && height > 0.0;
        let threshold = self.player.fluid_jump_threshold();
        let on_ground = self.player.ground.on_ground;
        if in_water && !(on_ground && height <= threshold) {
            // jumpInLiquid(WATER)
            self.player.velocity.y += f64::from(0.04f32);
        } else if in_lava && !(on_ground && self.player.fluid_height(LAVA) <= threshold) {
            // jumpInLiquid(LAVA)
            self.player.velocity.y += f64::from(0.04f32);
        } else if (on_ground || in_water && height <= threshold) && self.player.no_jump_delay == 0 {
            self.jump_from_ground()?;
            self.player.no_jump_delay = 10;
        }
        Ok(())
    }
    /// `BubbleColumnBlock.entityInside` with `Player.onAboveBubbleColumn` /
    /// `onInsideBubbleColumn`: pushed up (or dragged down), faster at the
    /// surface, never while flying.
    pub(super) fn bubble_column_inside(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        precise: bool,
    ) -> Result<()> {
        if !precise {
            return Ok(());
        }
        let drag = self
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("drag"))
            .is_some_and(|d| d == "true");
        let above = self.block(p.offset(0, 1, 0));
        // stateAbove.getCollisionShape(level, pos): the shape is asked at the
        // column's own position.
        let binding = self.collision_binding;
        let context = CollisionContext::empty(false);
        let empty = binding
            .collision_shape_with_context(&mut self.collisions(), above, p, &context)?
            .is_empty()
            && self.resources.fluids.fluid(above).kind() == FluidKind::Empty;
        if self.player.flying {
            return Ok(());
        }
        let v = self.player.velocity;
        let y = match (empty, drag) {
            (true, true) => (-0.9_f64).max(v.y - 0.03),
            (true, false) => 1.8_f64.min(v.y + 0.1),
            (false, true) => (-0.3_f64).max(v.y - 0.03),
            (false, false) => 0.7_f64.min(v.y + 0.06),
        };
        self.player.velocity = Vec3::new(v.x, y, v.z);
        if empty {
            // Entity.sendBubbleColumnParticles: two splashes and two bubbles
            // over the column's top, from the level random.
            let random = &mut self.scene.random;
            for bubble in [false, true, false, true] {
                let x = f64::from(p.x) + random.next_double();
                let z = f64::from(p.z) + random.next_double();
                self.player.events.push(MotionEvent::BubbleColumnParticle {
                    bubble,
                    position: Vec3::new(x, f64::from(p.y + 1), z),
                });
            }
        } else {
            self.player.fall_distance = 0.0;
        }
        Ok(())
    }
    fn has_liquid(&self, b: Aabb) -> Result<bool> {
        for x in b.min_position().x.floor_i32()..=b.max_position().x.floor_i32() {
            for y in b.min_position().y.floor_i32()..=b.max_position().y.floor_i32() {
                for z in b.min_position().z.floor_i32()..=b.max_position().z.floor_i32() {
                    if self.fluid_at(BlockPos::new(x, y, z)).kind() != FluidKind::Empty {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

pub(crate) fn ignite_contact(
    ticks: i32,
    player: bool,
    random: &mut impl RandomSource,
    multiplier: f64,
) -> i32 {
    let ticks = if ticks < 0 {
        ticks + 1
    } else if player {
        ticks + 1 + random.next_int_bound(2).unwrap_or(0)
    } else {
        ticks
    };
    if ticks >= 0 {
        ticks.max((160.0 * multiplier).ceil() as i32)
    } else {
        ticks
    }
}

/// `LivingEntity.handleFallFlyingCollisions`: a glide a block stopped takes
/// `(before - after) * 10 - 3`, and nothing when that is not positive.
pub(super) fn fly_into_wall_damage(before: f64, after: f64) -> f32 {
    ((before - after) * 10.0 - 3.0) as f32
}

#[cfg(test)]
mod fire_ignition_tests {
    use super::*;
    #[test]
    fn fire_hurts_before_twenty_tick_ignition_and_scales_duration() {
        let mut r = horizon_core::random::LegacyRandom::new(3);
        let mut ticks = -20;
        for _ in 0..19 {
            ticks = ignite_contact(ticks, true, &mut r, 0.4);
            assert!(ticks < 0);
        }
        assert_eq!(ignite_contact(ticks, true, &mut r, 0.4), 64);
    }
}

#[cfg(test)]
mod below_world_tests {
    use super::*;
    use crate::chunk::LevelShape;

    /// The player's health after one `server_hazards_tick` at `y` in a level of `shape`.
    fn health_after_hazards(shape: LevelShape, y: f64) -> f32 {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
        );
        let assets = Assets::load(&root).unwrap();
        let render = assets
            .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                root.clone(),
            ))
            .unwrap();
        let binding = crate::collisions::load(&root, &assets.registry).unwrap();
        let resources = MotionResources::load(&root, &assets).unwrap();
        let mut scene = World::test_scene(&assets, &render, 1).unwrap();
        scene.shape = shape;
        let mut player = PlayerMotion::new(&resources, Vec3::new(0.5, y, 0.5)).unwrap();
        MotionWorld {
            tag_items: None,
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            assets: &assets,
            collision_binding: &binding,
            resources: &resources,
            health: &resources.health,
        }
        .server_hazards_tick(false)
        .unwrap();
        player.health.health()
    }

    /// `Entity.checkBelowWorld` hurts below `Level.getMinY() - 64`: y = -64 in the End and the
    /// Nether (min Y 0), y = -128 in the Overworld, whatever the chunks' widened column holds.
    #[test]
    #[ignore = "daily"]
    fn the_void_starts_64_blocks_below_each_levels_floor() {
        assert_eq!(
            health_after_hazards(LevelShape::END, -64.5),
            16.0,
            "End: below -64"
        );
        assert_eq!(
            health_after_hazards(LevelShape::NETHER, -64.5),
            16.0,
            "Nether: below -64"
        );
        assert_eq!(
            health_after_hazards(LevelShape::END, -63.5),
            20.0,
            "End: above -64"
        );
        assert_eq!(
            health_after_hazards(LevelShape::OVERWORLD, -64.5),
            20.0,
            "Overworld: above -128"
        );
        assert_eq!(
            health_after_hazards(LevelShape::OVERWORLD, -128.5),
            16.0,
            "Overworld: below -128"
        );
    }
}
