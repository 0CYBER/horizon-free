//! A cart's `applyEffectsFromBlocks`: bubble columns, powder snow, cobwebs
//! and cactus (`CactusBlock.entityInside`), whose hits are taken once the
//! ticked cart is stored.
use super::*;
use horizon_client::{block_contact::FallCell, blocks::Fluid};
use horizon_core::geometry::VoxelShape;

impl Game<'_> {
    /// `AbstractMinecart.applyEffectsFromBlocks` walks the current box in
    /// the old behavior. The experiment walks each
    /// step twice, first axis by axis and then from old to current position.
    /// Each pass updates the fall after processing the blocks it touched.
    pub(in crate::game) fn cart_block_effects(
        &mut self,
        c: &mut Minecart,
        movement: Option<(Vec3, Option<Vec3>)>,
    ) {
        c.velocity = self
            .on_blocks(c.position, c.support.supporting_block)
            .slime_step(c.on_ground, c.velocity);
        if c.on_ground {
            self.body_steps_on_ore(c.position, c.support.supporting_block);
        }
        if c.push_by_bubble_column(
            &self.world,
            &self.pack.assets.registry,
            self.res.facts(),
            self.collision,
        ) {
            c.fall_distance = 0.0;
        }
        let at = c.position;
        let (from, original) = movement.unwrap_or((at, None));
        let bounds = c.bounds();
        let bounds_at = |p: Vec3| bounds.move_by(p.subtract(at));
        let facts = self.res.facts();
        let resets = &self.res.motion().fall_reset;
        let mut froze = false;
        let mut lava_hits = 0;
        horizon_client::falling_block::inside_blocks(
            bounds_at,
            from,
            at,
            original,
            |p, _, start, end| {
                let block = facts.get(self.world.block(p.x, p.y, p.z));
                let name = &*block.name;
                if resets.contains(name) && VoxelShape::block().clip(start, end, p).is_some() {
                    c.fall_distance = 0.0;
                }
                match name {
                    "minecraft:powder_snow" => {
                        if !horizon_client::falling_block::enters_powder_snow(
                            p,
                            c.fall_distance,
                            bounds_at(start),
                            end.subtract(start),
                        ) {
                            return false;
                        }
                        froze = true;
                        c.fall_distance = 0.0;
                        c.stuck = horizon_client::falling_block::powder_snow_multiplier();
                    }
                    "minecraft:cactus" if self.remote.is_none() => c.cactus_hits += 1,
                    "minecraft:cobweb" => {
                        c.fall_distance = 0.0;
                        c.stuck = horizon_client::falling_block::web_multiplier();
                    }
                    "minecraft:lava_cauldron" => {
                        let hit = horizon_client::entities::touches_lava_cauldron(
                            p,
                            bounds_at(start),
                            end.subtract(start),
                        );
                        lava_hits += usize::from(hit);
                        return hit;
                    }
                    _ => {}
                }
                // Visiting water zeroes this and all later checks until the
                // fluid sample is refreshed. Lava only queues a hurt here.
                if block.fluid != Fluid::None
                    && let Some((height, _)) = self.fluid_height_of(p.x, p.y, p.z, None)
                {
                    let hit = bounds_at(start).collided_along_vector(
                        end.subtract(start),
                        &[FallCell::fluid_box(p, height)],
                    );
                    if hit {
                        c.touched_water |= block.fluid == Fluid::Water;
                        lava_hits += usize::from(block.fluid == Fluid::Lava);
                    }
                    return hit;
                }
                true
            },
        );
        if lava_hits != 0 && self.remote.is_none() {
            c.ticks_frozen = 0;
            c.lava_hits += lava_hits;
        } else if froze {
            // InsideBlockEffectType.FREEZE: once per applyEffectsFromBlocks.
            c.ticks_frozen = (c.ticks_frozen + 1)
                .min(horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
        }
        self.cart_fall(c, from.y - at.y);
    }
    /// The cactus hits cart `id` (at `slot`) met in this tick's
    /// `applyEffectsFromBlocks`: `VehicleEntity.hurtServer` for 1 each, which
    /// an `Invulnerable` cart ignores. A hit that breaks it ends them.
    pub(super) fn cart_cactus_tick(&mut self, id: u32, slot: usize) {
        let Some(i) = cart_at(&self.carts, id, slot) else {
            return;
        };
        let hits = self.carts.update(i, |c| std::mem::take(&mut c.cactus_hits));
        let invulnerable = self
            .persist
            .raw
            .get(&id)
            .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Invulnerable"));
        for _ in 0..if invulnerable { 0 } else { hits } {
            let Some(i) = cart_at(&self.carts, id, slot) else {
                return;
            };
            self.hurt_cart_result(i, 1.0, false, false, CartHit::default());
        }
    }
    /// The landings of cart `id` (at `slot`) in this tick, handed to whoever rode it as it
    /// landed: a cart has no fall damage of its own, and one it picked up since made no fall.
    pub(super) fn cart_rider_falls(&mut self, id: u32, slot: usize) {
        let Some(i) = cart_at(&self.carts, id, slot) else {
            return;
        };
        if self.carts[i].rider_falls.is_empty() {
            return;
        }
        let falls = self.carts.update(i, |c| std::mem::take(&mut c.rider_falls));
        for fall in falls {
            self.fall_to(&fall.riders, fall.distance, fall.modifier, fall.source);
        }
    }
}
