//! `ItemEntity` methods, water splash adapter, and step/environment helpers.
use super::*;

pub(super) struct ItemWater<'a, F> {
    pub(super) position: Vec3,
    pub(super) velocity: Vec3,
    pub(super) width: f32,
    pub(super) random: &'a mut horizon_core::random::LegacyRandom,
    pub(super) splash: &'a mut F,
}
impl<F: FnMut(ItemSplash)> horizon_world::water_splash::WaterSplashWorld for ItemWater<'_, F> {
    type Error = std::convert::Infallible;
    type Entity = ();
    type Sound = ();
    fn this_entity(&self) {}
    fn controlling_passenger(&mut self) -> Result<Option<()>, Self::Error> {
        Ok(None)
    }
    fn velocity(&mut self, _: ()) -> Result<Vec3, Self::Error> {
        Ok(self.velocity)
    }
    fn splash_sound(&mut self, _: bool) -> Result<(), Self::Error> {
        Ok(())
    }
    fn random_float(&mut self) -> Result<f32, Self::Error> {
        Ok(self.random.next_float())
    }
    fn random_double(&mut self) -> Result<f64, Self::Error> {
        Ok(self.random.next_double())
    }
    fn play_sound(&mut self, _: (), volume: f32, pitch: f32) -> Result<(), Self::Error> {
        let at = [self.position.x, self.position.y, self.position.z];
        (self.splash)(ItemSplash::Sound { at, volume, pitch });
        Ok(())
    }
    fn position(&self) -> Vec3 {
        self.position
    }
    fn width(&self) -> f32 {
        self.width
    }
    fn particle(
        &mut self,
        kind: horizon_world::water_splash::SplashParticle,
        position: Vec3,
        velocity: Vec3,
    ) -> Result<(), Self::Error> {
        (self.splash)(ItemSplash::Particle {
            bubble: matches!(kind, horizon_world::water_splash::SplashParticle::Bubble),
            at: [position.x, position.y, position.z],
            velocity: [velocity.x, velocity.y, velocity.z],
        });
        Ok(())
    }
    fn splash_event(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl ItemEnvironmentTick {
    /// How many of its hits `Entity.lavaHurt` plays the burn sound for
    /// (`ItemEntity.shouldPlayLavaHurtSound`): the one that destroys it, and each every 10 ticks.
    pub fn lava_hurt_sounds(&self, tick: u32) -> u32 {
        if tick.is_multiple_of(10) {
            self.lava_hits
        } else {
            u32::from(self.lava_killed)
        }
    }
}

impl ItemStep {
    /// The landing position and accumulated fall distance, before block contact.
    pub fn landed(&self) -> Option<(BlockPos, f64)> {
        self.landed
    }

    /// The attempted displacement before collision clipping, used to order the block sweep.
    pub fn original_movement(&self) -> Option<Vec3> {
        self.movement
            .filter(|_| self.fall_move.is_some_and(|(_, _, applied)| applied))
    }
}
#[cfg(test)]
impl ItemEntity {
    /// A whole `ItemEntity.tick` for the unit tests, in the order the game
    /// runs it: fluid push, move, bubble column, settle, fluid push.
    pub(crate) fn tick(
        &mut self,
        world: &World,
        registry: &horizon_world::registry::BlockRegistry,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        no_physics: bool,
        fluids: &crate::motion::FluidResources,
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
        blocks: Option<&BoundMovementProperties>,
    ) -> bool {
        let context = crate::test_resources::server_loop_context();
        let before = self.velocity;
        let (water, lava) = self.update_fluids(world, fluids, context);
        self.water_entry(water > 0.0, self.ticks == 0, before, &mut |_| {});
        self.lava_fall(lava > 0.0);
        let step = self.tick_move(
            world,
            facts,
            collision,
            no_physics,
            (water, lava),
            entity_boxes,
            border,
            blocks,
            context,
        );
        crate::motion::bubble_column_push(
            world,
            registry,
            facts,
            collision,
            self.bounds(),
            &mut self.velocity,
        );
        let alive = self.tick_settle(world, facts, no_physics, step, blocks, context);
        let before = self.velocity;
        let (water, _) = self.update_fluids(world, fluids, context);
        self.water_entry(water > 0.0, false, before, &mut |_| {});
        alive
    }
}
impl ItemEntity {
    /// `PersistentEntitySectionManager.Callback.onMove` appends the item to the section it
    /// moves into, as joining appends it to its first.
    pub fn enter_section(&mut self) {
        self.section_order = NEXT_ITEM_SECTION_ORDER.fetch_add(1, Ordering::Relaxed);
    }
    /// The item's own tick moved it here from `from`: into another section, it is filed
    /// there after the items already in it.
    pub fn moved_from(&mut self, from: Vec3) {
        if SectionPos::containing(from) != SectionPos::containing(self.position) {
            self.enter_section();
        }
    }
    /// A move by something other than the item's own tick (a piston, a teleport): into
    /// another section, it is filed there after the items already in it.
    pub fn set_position(&mut self, position: Vec3) {
        if self.join.is_joined()
            && SectionPos::containing(self.position) != SectionPos::containing(position)
        {
            self.enter_section();
        }
        self.position = position;
    }
    pub const WIDTH: f64 = 0.25;
    /// `EntityType.ITEM` declares `eyeHeight(0.2125F)`: an item is lit from the
    /// block its eye is in, most of a block above the one its base rests in.
    /// Vanilla's `eyeHeight` is a `float`, widened to `double` by
    /// `Entity.getEyeY`, so this is the widened `f32`, not the `f64` literal.
    pub const EYE_HEIGHT: f64 = 0.2125f32 as f64;
    /// Vanilla `[width, height, eye_height]` (`EntityType.ITEM`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [
            Self::WIDTH as f32,
            Self::WIDTH as f32,
            Self::EYE_HEIGHT as f32,
        ]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn width(&self) -> f32 {
        self.dims()[0]
    }
    pub fn height(&self) -> f32 {
        self.dims()[1]
    }
    pub fn eye_height(&self) -> f64 {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .map_or(Self::EYE_HEIGHT, |[_, _, e]| f64::from(e))
    }
    /// `Entity.getLightProbePosition(partialTick)` for a dropped item: the eye
    /// position (`getEyePosition`) over the position drawn this frame
    /// (`getPosition(partialTick)`), not this tick's own.
    pub fn light_probe(&self, partial: f64) -> [f64; 3] {
        [
            self.previous.x + (self.position.x - self.previous.x) * partial,
            self.previous.y + (self.position.y - self.previous.y) * partial + self.eye_height(),
            self.previous.z + (self.position.z - self.previous.z) * partial,
        ]
    }
    /// `EntityRenderer.getPackedLightCoords` for a dropped item: the level's
    /// sky light over the block light of the cell it is lit from, which
    /// `EntityRenderer.getBlockLightLevel` puts at 15 while the item
    /// `isOnFire`. `light` is the level's packed light (sky high, block low);
    /// `environment_tick` clears the fire ticks of a fire-immune stack, as
    /// `ItemEntity.fireImmune` makes it never on fire.
    pub fn render_light(&self, light: u8) -> u32 {
        let block = if self.fire_ticks > 0 { 15 } else { light & 15 };
        (u32::from(light >> 4) * 16) | ((u32::from(block) * 16) << 8)
    }
    #[inline]
    pub fn bounds(&self) -> Aabb {
        let [w, height, _] = self.dims();
        let h = f64::from(w) / 2.0;
        let fh = f64::from(height);
        let position = self.position;
        let (min, max) = (
            Vec3::new(position.x - h, position.y, position.z - h),
            Vec3::new(position.x + h, position.y + fh, position.z + h),
        );
        // With a finite, non-negative size (mod answers are bounded to that
        // at ask time, and vanilla is) and a non-NaN position, the corners
        // are ordered and `Aabb::new`'s Java min/max return them unchanged.
        // Otherwise (a NaN position collapses that axis to its min corner
        // under `new`) keep the long way.
        if position.x.is_nan()
            || position.y.is_nan()
            || position.z.is_nan()
            || !(h >= 0.0 && h.is_finite() && fh >= 0.0 && fh.is_finite())
        {
            Aabb::new(min, max)
        } else {
            Aabb::new_ordered(min, max)
        }
    }
    /// `ItemEntity.hurtServer`'s subtraction, in float and then truncated. What a
    /// destroyed item held stays in it until `hurt(0)` takes it out.
    pub fn take_damage(&mut self, amount: f32) {
        self.health = (self.health as f32 - amount) as i32;
        self.destroyed = self.health <= 0;
    }
    /// `ItemEntity.hurtServer`'s health: `amount` off the health, and an item
    /// whose health reaches 0 is destroyed at once (`ItemStack.onDestroyed`,
    /// then `discard`), so what it held leaves it here. None while the item
    /// survives; the emptied stacks otherwise.
    pub fn hurt(&mut self, amount: i32) -> Option<Vec<ItemStack>> {
        self.health -= amount;
        if self.health > 0 {
            return None;
        }
        self.destroyed = true;
        // `ItemStack.onDestroyed` runs the item's own arm, and the component
        // the stack holds is the dispatch: a bundle's (`BundleItem.onDestroyed`)
        // `bundle_contents` and a container item's (`BlockItem.onDestroyed`)
        // `container`, which a mod's own item carries in the same way.
        let mut spilled = crate::bundle::destroyed(&mut self.stack);
        spilled.extend(crate::item_data::destroyed_container(&mut self.stack));
        Some(spilled)
    }
    /// The ItemEntity snapshot used by both its move and its noCollision check.
    pub(super) fn collision_context(
        &self,
    ) -> horizon_world::collision_context::CollisionContext<'static> {
        use horizon_world::collision_context::{
            CollisionContext, CollisionEntity, EntityContextKind,
        };
        CollisionContext::for_entity(
            CollisionEntity {
                identity: horizon_world::entity_obstruction::EntityIdentity(u64::from(self.id)),
                kind: EntityContextKind::Item,
                y: self.position.y,
                descending: false,
                main_hand: None,
            },
            false,
        )
    }
    /// `Entity.updateFluidInteraction`: water resets the fall, and entering
    /// it after the first tick runs `doWaterSplashEffect` at `velocity`, the
    /// motion before the fluids' currents push it, from the item's own random.
    pub fn water_entry<F: FnMut(ItemSplash)>(
        &mut self,
        in_water: bool,
        first_tick: bool,
        velocity: Vec3,
        splash: &mut F,
    ) {
        if in_water {
            self.fall_distance = 0.0;
        }
        if in_water && !self.was_touching_water && !first_tick {
            // The splash draws from the item's own random, which its escape speed
            // (`moveTowardsClosestSpace`) also draws from: the fuzzer's rows show
            // vanilla's escape value 62 steps further along that random per water entry.
            let width = self.width();
            water_splash_effect(self.position, velocity, width, &mut self.random, splash);
        }
        self.was_touching_water = in_water;
    }
    /// `Entity.moveTowardsClosestSpace` from the middle of the item's box:
    /// towards the nearest side of its block (north, south, west, east or
    /// up) without a full collision cube, at `speed` (`nextFloat() * 0.2 +
    /// 0.1`).
    pub fn move_towards_closest_space(&mut self, world: &World, facts: &BlockFacts, speed: f32) {
        self.velocity = towards_closest_space(
            self.position,
            self.bounds(),
            self.velocity,
            world,
            facts,
            speed,
        );
    }
    /// `ItemEntity.setUnderwaterMovement` / `setUnderLavaMovement`: horizontal
    /// drag is a float (`0.99F` / `0.95F`), and a slow item is lifted by
    /// `5.0E-4F` while slower than `0.06F`.
    pub(super) fn set_fluid_movement(&mut self, drag: f32) {
        let drag = f64::from(drag);
        let lift = if self.velocity.y < f64::from(0.06_f32) {
            f64::from(5.0e-4_f32)
        } else {
            0.0
        };
        self.velocity = Vec3::new(
            self.velocity.x * drag,
            self.velocity.y + lift,
            self.velocity.z * drag,
        );
    }
    /// The rest of `ItemEntity.tick`, after the bubble column's push: slime,
    /// drag, block contact, age. Returns false when the item should be
    /// removed. The game then runs the fluid push again (`ItemEntity.tick`
    /// refreshes immersion after moving).
    pub fn tick_settle(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        no_physics: bool,
        step: ItemStep,
        blocks: Option<&BoundMovementProperties>,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> bool {
        if step.movement.is_some() {
            // Entity.applyEffectsFromBlocks -> SlimeBlock.stepOn, with the
            // vertical speed the bounce just left (before the air drag).
            if !no_physics {
                self.slime_step_on(world, facts, blocks);
            }
            // `float friction = getAirDrag()` (0.98F); on the ground, times
            // the block's friction as a float, then widened for the scale.
            let mut friction = 0.98_f32;
            if self.on_ground {
                let below = body_on_pos(
                    world,
                    facts,
                    blocks,
                    self.position,
                    self.support.supporting_block,
                    0.999_999,
                );
                friction *= block_friction(context, self.id, "minecraft:item", world, facts, below);
            }
            let friction = f64::from(friction);
            let air = f64::from(0.98_f32);
            self.velocity = Vec3::new(
                self.velocity.x * friction,
                self.velocity.y * air,
                self.velocity.z * friction,
            );
            if self.on_ground && self.velocity.y < 0.0 {
                self.velocity.y *= -0.5;
            }
        }
        // Keep the original mod-block notification at settle, after vertical
        // contact can consume the stack. Step parts ran before the inside walk.
        if !no_physics && self.on_ground {
            let position = body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.2,
            );
            let state = world.block(position.x, position.y, position.z);
            crate::block_contact::step_on(
                &facts.get(state).name,
                crate::block_contact::Contact {
                    entity: self.id as i32,
                    kind: "minecraft:item",
                    state,
                    position,
                },
            );
        }
        if self.velocity.subtract(step.old_velocity).length_squared() > 0.01 {
            self.needs_sync = true;
        }
        if self.age != i16::MIN as i32 {
            self.age = self.age.wrapping_add(1);
        }
        self.age < 6000 && self.position.y >= f64::from(world.shape.min_y - 64)
    }
    /// `Entity.makeStuckInBlock` as `WebBlock.entityInside` and
    /// `PowderSnowBlock.entityInside` call it for an item (which, unlike a
    /// living entity, is stuck whatever block its feet are in): the speed
    /// factor of the last such block the item's box (deflated by `1.0E-5`) is
    /// in.
    pub(super) fn stuck_multiplier(&self, world: &World, facts: &BlockFacts) -> Option<Vec3> {
        let b = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut stuck = None;
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    match &*facts.get(world.block(x, y, z)).name {
                        "minecraft:cobweb" => {
                            stuck = Some(Vec3::new(0.25, f64::from(0.05_f32), 0.25));
                        }
                        "minecraft:powder_snow" => {
                            stuck = Some(Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32)));
                        }
                        _ => {}
                    }
                }
            }
        }
        stuck
    }
    /// `SlimeBlock.stepOn` for an item on the ground: slow vertical speed
    /// drags the horizontal speed, on idle ticks too.
    pub(super) fn slime_step_on(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        blocks: Option<&BoundMovementProperties>,
    ) {
        if !self.on_ground {
            return;
        }
        let p = body_on_pos(
            world,
            facts,
            blocks,
            self.position,
            self.support.supporting_block,
            0.2,
        );
        if &*facts.get(world.block(p.x, p.y, p.z)).name != "minecraft:slime_block" {
            return;
        }
        if let Some(scale) = slime_step_on_scale(self.velocity.y) {
            self.velocity.x *= scale;
            self.velocity.z *= scale;
        }
    }

    /// `PistonMovingBlockEntity.causeBounce` for a dropped item. Vanilla then
    /// runs `Entity.move(MoverType.PISTON)`, which leaves the ground on an
    /// upward push; without that, `ItemEntity.tick` skips movement 3 of 4 ticks
    /// while `onGround` with no horizontal speed and gravity eats the bounce.
    pub fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = horizon_world::piston_push::bounce_velocity(movement, self.velocity);
        self.on_ground = false;
        self.needs_sync = true;
        self.support = Default::default();
    }
    /// `HoneyBlock.entityInside` for the honey blocks this item's box is in
    /// (`Entity.checkInsideBlocks`, deflated by `1.0E-5`). Slide sounds and
    /// entity event 53 are skipped (`doesEntityDoHoneyBlockSlideEffects` is
    /// false for an item).
    pub(super) fn apply_honey_slide(&mut self, world: &World, facts: &BlockFacts) {
        let b = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (b.min_position(), b.max_position());
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    if &*facts.get(world.block(x, y, z)).name == "minecraft:honey_block" {
                        self.honey_block_inside([x, y, z]);
                    }
                }
            }
        }
    }
    /// `HoneyBlock.isSlidingDown` then `doSlideMovement`. `getOldDeltaY` /
    /// `getNewDeltaY` wrap the stored velocity the same way they do for every
    /// entity (`vy / 0.98F + 0.08`).
    pub(crate) fn honey_block_inside(&mut self, pos: [i32; 3]) {
        let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
        let new_delta_y = |dy: f64| (dy - 0.08) * f64::from(0.98_f32);
        let [x, y, z] = pos.map(f64::from);
        if self.on_ground
            || self.position.y > y + 0.9375 - 1.0e-7
            || old_delta_y(self.velocity.y) >= -0.08
        {
            return;
        }
        let dx = (x + 0.5 - self.position.x).abs();
        let dz = (z + 0.5 - self.position.z).abs();
        let overlap = 0.4375 + f64::from(self.width()) / 2.0;
        if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
            return;
        }
        let v = self.velocity;
        let old = old_delta_y(v.y);
        self.velocity = if old < -0.13 {
            let factor = -0.05 / old;
            Vec3::new(v.x * factor, new_delta_y(-0.05), v.z * factor)
        } else {
            Vec3::new(v.x, new_delta_y(-0.05), v.z)
        };
    }
    /// `ItemEntity.tick`'s pickup delay countdown: one tick off a positive
    /// delay, never below zero, and an infinite delay stays where it is.
    pub(super) fn tick_pickup_delay(&mut self) {
        if self.pickup_delay > 0 && !self.has_infinite_pickup_delay() {
            self.pickup_delay -= 1;
        }
    }
    /// `ItemEntity.tick`'s lifetime discard: `age >= 6000`, on the server only.
    /// A client keeps the entity until the server's removal packet arrives.
    pub fn expired(&self, server: bool) -> bool {
        server && self.age >= 6000
    }
    fn has_infinite_pickup_delay(&self) -> bool {
        self.pickup_delay == i64::from(i16::MAX) || self.pickup_delay == i64::from(u32::MAX)
    }
    /// `ItemEntity.isMergable` at `age`: a stack below its size whose pickup
    /// delay isn't infinite, before its lifetime ends.
    pub(super) fn mergeable(&self, age: i32, max_stack: u32) -> bool {
        !self.has_infinite_pickup_delay()
            && age != i16::MIN as i32
            && age < 6000
            && self.stack.count < max_stack
    }
}
