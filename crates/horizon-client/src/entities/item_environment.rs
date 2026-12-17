use super::*;

impl ItemEntity {
    /// `Entity.applyEffectsFromBlocks` after the move: lava, fire and cactus
    /// hurt the item, then water or rain (`in_rain`, `Entity.isInRain`) puts it
    /// out. Each hit posts `entity_damage` at the item's position, and the hit
    /// that destroys it ends the pass. The burning of `Entity.baseTick` is
    /// [`ItemEntity::burning_tick`]'s.
    pub fn environment_tick(
        &mut self,
        mut world: &World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        in_rain: bool,
    ) -> ItemEnvironmentTick {
        self.environment_tick_inner(
            &mut world,
            facts,
            registry,
            can_be_hurt_by,
            in_rain,
            |_, _| false,
        )
    }
    /// As `environment_tick`, allowing the caller to decide each actual damage attempt.
    pub fn environment_tick_with_hook(
        &mut self,
        mut world: &mut World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        in_rain: bool,
        mut invulnerable: impl FnMut(&mut World, &str) -> bool,
    ) -> ItemEnvironmentTick {
        self.environment_tick_inner(
            &mut world,
            facts,
            registry,
            can_be_hurt_by,
            in_rain,
            |world, damage| invulnerable(world, damage),
        )
    }
    fn environment_tick_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        in_rain: bool,
        mut invulnerable: impl FnMut(&mut W, &str) -> bool,
    ) -> ItemEnvironmentTick {
        let fluid = self.fluid_at_feet(world, facts);
        let fire_immune = !can_be_hurt_by(&self.stack, "minecraft:in_fire");
        let mut hits = ItemHits::default();
        if fire_immune {
            self.fire_ticks = 0;
        }
        // `Entity.applyEffectsFromBlocks` snapshots `isOnFire` before the block
        // contacts, which may ignite the item this tick, then puts it out in
        // water or rain; the hiss compares the two.
        let was_on_fire = self.fire_ticks > 0;
        let blocks_apply = self.health > 0;
        let mut lava_hurt = false;
        // One scan of the blocks the item's box touches, for the lava
        // cauldrons, the fire and the cactus below: each asked for this scan
        // (and its own deflated ranges) before. The reads are pure, and the
        // hits below touch no block, so gathering them first changes nothing.
        let bounds = self.bounds();
        let fire_box = bounds.deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let cauldron_epsilon = f64::from(1e-5_f32);
        let cauldron_box = bounds.deflate(Vec3::new(
            cauldron_epsilon,
            cauldron_epsilon,
            cauldron_epsilon,
        ));
        let range = |b: Aabb| {
            (
                (
                    b.min_position().x.floor_i32(),
                    b.min_position().y.floor_i32(),
                    b.min_position().z.floor_i32(),
                ),
                (
                    b.max_position().x.floor_i32(),
                    b.max_position().y.floor_i32(),
                    b.max_position().z.floor_i32(),
                ),
            )
        };
        let (fire_lo, fire_hi) = range(fire_box);
        let (cauldron_lo, cauldron_hi) = range(cauldron_box);
        let (mut fire_damage, mut cactus, mut cauldron_contacts) = (0.0f32, false, 0usize);
        for x in fire_lo.0.min(cauldron_lo.0)..=fire_hi.0.max(cauldron_hi.0) {
            for y in fire_lo.1.min(cauldron_lo.1)..=fire_hi.1.max(cauldron_hi.1) {
                for z in fire_lo.2.min(cauldron_lo.2)..=fire_hi.2.max(cauldron_hi.2) {
                    let Some(state) = registry.state(world.block(x, y, z)) else {
                        continue;
                    };
                    let in_fire_range = (fire_lo.0..=fire_hi.0).contains(&x)
                        && (fire_lo.1..=fire_hi.1).contains(&y)
                        && (fire_lo.2..=fire_hi.2).contains(&z);
                    let in_cauldron_range = (cauldron_lo.0..=cauldron_hi.0).contains(&x)
                        && (cauldron_lo.1..=cauldron_hi.1).contains(&y)
                        && (cauldron_lo.2..=cauldron_hi.2).contains(&z);
                    match state.name.as_str() {
                        "minecraft:fire" if in_fire_range => {
                            fire_damage = fire_damage.max(1.0);
                        }
                        "minecraft:soul_fire" if in_fire_range => {
                            fire_damage = fire_damage.max(2.0);
                        }
                        "minecraft:cactus" if in_fire_range => cactus = true,
                        "minecraft:lava_cauldron"
                            if in_cauldron_range && lava_cauldron_contact(bounds, x, y, z) =>
                        {
                            cauldron_contacts += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        // LavaCauldronBlock.entityInside applies LAVA_IGNITE and then lavaHurt.
        // A cauldron is not a lava fluid, and removed items get no block effects.
        if self.health > 0 && !fire_immune {
            let contacts = usize::from(fluid == Fluid::Lava) + cauldron_contacts;
            if contacts > 0 {
                self.fire_ticks = self.fire_ticks.max(300);
            }
            // StepBasedCollector coalesces ignition but keeps each lavaHurt.
            for _ in 0..contacts {
                if self.health <= 0 {
                    break;
                }
                if can_be_hurt_by(&self.stack, "minecraft:lava")
                    && !invulnerable(world, "minecraft:lava")
                {
                    hits.hit(self, 4);
                    lava_hurt = true;
                }
            }
        }
        if fire_damage > 0.0 && !fire_immune {
            self.fire_ticks = self.fire_ticks.max(160);
            if can_be_hurt_by(&self.stack, "minecraft:in_fire")
                && !invulnerable(world, "minecraft:in_fire")
            {
                hits.hit(self, fire_damage as i32);
            }
        }
        // CactusBlock.entityInside: `entity.hurt(cactus, 1.0)`, a point a tick
        // (an item has no hurt cooldown), unless `canBeHurtBy` skips it.
        if cactus
            && can_be_hurt_by(&self.stack, "minecraft:cactus")
            && !invulnerable(world, "minecraft:cactus")
        {
            hits.hit(self, 1);
        }
        let extinguished =
            blocks_apply && self.extinguish_if_wet(fluid == Fluid::Water, in_rain, was_on_fire);
        ItemEnvironmentTick {
            alive: self.health > 0,
            lava_hurt,
            extinguished,
            spilled: hits.spilled,
            damage_events: hits.events,
        }
    }
}
