use super::*;
use horizon_world::{entity_move::MovementRecord, registry::BlockRegistry};

/// What the block effects need to know besides the item and its blocks.
#[derive(Clone, Copy, Default)]
pub struct ItemSurroundings<'a> {
    /// `Entity.isInRain`.
    pub in_rain: bool,
    /// The states' own shapes, for the powder snow and the filled cauldrons that put the
    /// item out. None: they do not.
    pub registry: Option<&'a BlockRegistry>,
}

/// What one step of `InsideBlockEffectApplier.StepBasedCollector` holds for an item, applied in
/// `InsideBlockEffectType` order: fire, lava, then what puts it out.
#[derive(Default)]
struct StepEffects {
    /// The `fireDamage` of each fire block.
    flames: Vec<f32>,
    lava: usize,
    water: bool,
    /// Powder snow and filled cauldrons, which change when they put out a burning item.
    put_out_by: Vec<BlockPos>,
}

impl ItemEntity {
    /// The move whose blocks reach the item this tick: the one it just made or, at rest, its last.
    pub fn contact_move(&self) -> MovementRecord {
        self.last_move.unwrap_or(MovementRecord {
            from: self.previous,
            to: self.position,
            original: None,
        })
    }
    /// `Entity.applyEffectsFromBlocks` after the move: lava, fire, cactus, water,
    /// powder snow and cauldrons reach the item along its whole [`ItemEntity::contact_move`],
    /// then rain (`in_rain`, `Entity.isInRain`) puts it out. Each hit posts `entity_damage` at the
    /// item's position, and the hit that destroys it ends the pass. The burning of
    /// `Entity.baseTick` is [`ItemEntity::burning_tick`]'s.
    pub fn environment_tick(
        &mut self,
        mut world: &World,
        facts: &BlockFacts,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        in_rain: bool,
    ) -> ItemEnvironmentTick {
        let around = ItemSurroundings {
            in_rain,
            ..ItemSurroundings::default()
        };
        self.environment_tick_inner(&mut world, facts, can_be_hurt_by, around, |_, _| false)
    }
    /// As `environment_tick`, allowing the caller to decide each actual damage attempt.
    pub fn environment_tick_with_hook(
        &mut self,
        mut world: &mut World,
        facts: &BlockFacts,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        around: ItemSurroundings<'_>,
        mut invulnerable: impl FnMut(&mut World, &str) -> bool,
    ) -> ItemEnvironmentTick {
        self.environment_tick_inner(
            &mut world,
            facts,
            can_be_hurt_by,
            around,
            |world, damage| invulnerable(world, damage),
        )
    }
    fn environment_tick_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        facts: &BlockFacts,
        can_be_hurt_by: &dyn Fn(&ItemStack, &str) -> bool,
        around: ItemSurroundings<'_>,
        mut invulnerable: impl FnMut(&mut W, &str) -> bool,
    ) -> ItemEnvironmentTick {
        use crate::block_contact::{InsideShape, entity_inside_shape};
        use horizon_items::blocks::contact::{
            AIR, CACTUS, FIRE, LAVA, LAVA_CAULDRON, POWDER_SNOW, POWDER_SNOW_CAULDRON, SOUL_FIRE,
            WATER_CAULDRON,
        };
        let fire_immune = !can_be_hurt_by(&self.stack, "minecraft:in_fire");
        let mut hits = ItemHits::default();
        if fire_immune {
            self.fire_ticks = 0;
        }
        // `Entity.applyEffectsFromBlocks` snapshots `isOnFire` before the block
        // contacts, which may ignite the item this tick, then puts it out in
        // water or rain; the hiss compares the two.
        let was_on_fire = self.fire_ticks > 0;
        let (mut lava_hits, mut lava_killed) = (0, false);
        let mut put_out_by = Vec::new();
        let movement = self.contact_move();
        let (from, to) = (movement.from, movement.to);
        let (bounds, position) = (self.bounds(), self.position);
        let bounds_at = move |p: Vec3| bounds.move_by(p.subtract(position));
        // Water, powder snow and cauldrons only matter to an item that burns already or catches fire on the way.
        let near =
            crate::block_contact::contacts_moving(world, facts, bounds_at(from), bounds_at(to));
        let harmful = near & (FIRE | SOUL_FIRE | CACTUS | LAVA | LAVA_CAULDRON) != 0;
        let mut steps: Vec<StepEffects> = Vec::new();
        if harmful || was_on_fire {
            let (mut last_step, mut advanced) = (-1, true);
            crate::falling_block::inside_blocks_by_step(
                bounds_at,
                from,
                to,
                movement.original,
                |at, _, start, end, step| {
                    let state = world.block(at.x, at.y, at.z);
                    let contact = facts.contact(state);
                    if self.destroyed || contact & AIR != 0 {
                        return false;
                    }
                    let travel = end.subtract(start);
                    if contact & LAVA_CAULDRON != 0
                        && !touches_lava_cauldron(at, bounds_at(start), travel)
                    {
                        return false;
                    }
                    let quenches =
                        contact & (POWDER_SNOW | WATER_CAULDRON | POWDER_SNOW_CAULDRON) != 0;
                    let quencher = around.registry.filter(|_| quenches);
                    if let Some(state) = quencher.and_then(|registry| registry.state(state)) {
                        let (name, fall) = (state.name.as_str(), self.fall_distance);
                        let inside = match entity_inside_shape(name, &state.properties, fall, at) {
                            InsideShape::Full => true,
                            InsideShape::Empty => false,
                            InsideShape::Boxes(boxes) => {
                                bounds_at(start).collided_along_vector(travel, &boxes)
                            }
                        };
                        if !inside {
                            return false;
                        }
                    }
                    if step != last_step {
                        (last_step, advanced) = (step, true);
                    }
                    // CactusBlock.entityInside: `entity.hurt(cactus, 1.0)` at once, before the
                    // queued effects, unless `canBeHurtBy` skips it.
                    if contact & CACTUS != 0
                        && can_be_hurt_by(&self.stack, "minecraft:cactus")
                        && !invulnerable(world, "minecraft:cactus")
                    {
                        hits.hit(self, 1);
                    }
                    let flame = match contact & (FIRE | SOUL_FIRE) {
                        0 => None,
                        SOUL_FIRE => Some(2.0),
                        _ => Some(1.0),
                    };
                    let fluid = facts.get(state).fluid;
                    let in_fluid = matches!(fluid, Fluid::Water | Fluid::Lava)
                        && crate::block_contact::fluid_box_at(world, facts, at)
                            .is_some_and(|b| bounds_at(start).collided_along_vector(travel, &[b]));
                    let lava = contact & LAVA_CAULDRON != 0 || in_fluid && fluid == Fluid::Lava;
                    let water = in_fluid && fluid == Fluid::Water;
                    if fire_immune || flame.is_none() && !lava && !water && quencher.is_none() {
                        return true;
                    }
                    if std::mem::take(&mut advanced) {
                        steps.push(StepEffects::default());
                    }
                    if let Some(effects) = steps.last_mut() {
                        effects.flames.extend(flame);
                        effects.lava += usize::from(lava);
                        effects.water |= water;
                        effects.put_out_by.extend(quencher.map(|_| at));
                    }
                    true
                },
            );
        }
        // `StepBasedCollector.applyAndClear`: the first lethal hit ends the pass.
        for step in steps {
            if !step.flames.is_empty() && !self.destroyed {
                self.fire_ticks = self.fire_ticks.max(160);
            }
            for damage in step.flames {
                if !self.destroyed
                    && can_be_hurt_by(&self.stack, "minecraft:in_fire")
                    && !invulnerable(world, "minecraft:in_fire")
                {
                    hits.hit(self, damage as i32);
                }
            }
            if step.lava > 0 && !self.destroyed {
                self.fire_ticks = self.fire_ticks.max(300);
            }
            // The ignition is queued once a step, each block's lavaHurt on its own.
            for _ in 0..step.lava {
                if !self.destroyed
                    && can_be_hurt_by(&self.stack, "minecraft:lava")
                    && !invulnerable(world, "minecraft:lava")
                {
                    hits.hit(self, 4);
                    lava_hits += 1;
                    lava_killed = self.destroyed;
                }
            }
            // runBefore(EXTINGUISH): the blocks change only for an item that burns by then.
            let quenched = !step.put_out_by.is_empty();
            if self.fire_ticks > 0 && !self.destroyed {
                put_out_by.extend(step.put_out_by);
            }
            if (step.water || quenched) && !self.destroyed {
                // Entity.clearFire.
                self.fire_ticks = self.fire_ticks.min(0);
            }
        }
        let extinguished = self.extinguish_if_wet(around.in_rain, was_on_fire);
        ItemEnvironmentTick {
            alive: !self.destroyed,
            lava_hits,
            lava_killed,
            put_out_by,
            extinguished,
            spilled: hits.spilled,
            damage_events: hits.events,
        }
    }
}
