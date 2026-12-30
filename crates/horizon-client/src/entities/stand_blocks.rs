//! An armor stand's `LivingEntity` answers to the block under it: its attributes, the bounce and
//! the block speed factor.
use super::{
    ArmorStand,
    body_blocks::{BodyOnBlocks, BounceRules},
};
use crate::{blocks::BlockFacts, entity_rules::EntityRules, world::World};
use horizon_world::{
    movement_properties::BoundMovementProperties, native_load_context::LoopContext,
};

impl ArmorStand {
    /// `LivingEntity.getAttributeValue`, `default` while no map holds the attribute.
    pub(super) fn attribute_or(&self, name: &str, default: f64) -> f64 {
        self.live
            .built()
            .and_then(|map| {
                map.value_of(name, horizon_world::attribute_map::ValueKind::Computed)
                    .ok()
            })
            .unwrap_or(default)
    }

    pub(super) fn on_blocks<'a>(
        &self,
        world: &'a World,
        facts: &'a BlockFacts,
        blocks: &'a BoundMovementProperties,
    ) -> BodyOnBlocks<'a> {
        BodyOnBlocks {
            world,
            facts,
            blocks,
            position: self.position,
            support: self.support.supporting_block,
        }
    }

    /// `LivingEntity.getEffectiveGravity`: Slow Falling holds a `falling` stand's at 0.01.
    pub fn effective_gravity(&self, falling: bool) -> f64 {
        let gravity = self.get_gravity();
        if falling && self.has_effect("minecraft:slow_falling") {
            gravity.min(0.01)
        } else {
            gravity
        }
    }

    /// Its `air_drag_modifier` attribute.
    pub fn air_drag_modifier(&self) -> f32 {
        self.attribute_or("minecraft:air_drag_modifier", 1.0) as f32
    }

    /// `LivingEntity.computeModifiedFriction` of an air drag.
    pub(super) fn air_drag(&self, drag: f32) -> f32 {
        (1.0 - (1.0 - drag) * self.air_drag_modifier()).clamp(0.0, 1.0)
    }

    /// `LivingEntity`'s `getEffectiveGravity`, `getAirDrag` and `getEntityBounciness`.
    pub(super) fn bounce_rules(&self) -> BounceRules {
        BounceRules {
            gravity: self.effective_gravity(self.velocity.y <= 0.0),
            air_drag: self.air_drag(0.98),
            bounciness: self.attribute_or("minecraft:bounciness", 0.0),
            living: true,
        }
    }

    /// `LivingEntity.getBlockSpeedFactor`: the block's, moved toward 1 by `movement_efficiency`.
    pub(super) fn block_speed_factor(
        &self,
        world: &World,
        blocks: &BoundMovementProperties,
        context: &LoopContext,
    ) -> f32 {
        let factor = crate::motion::block_speed_factor_at(
            world,
            blocks,
            context,
            self.position,
            self.support.supporting_block,
        );
        let efficiency = self.movement_efficiency() as f32;
        factor + efficiency * (1.0 - factor)
    }

    /// The `movement_efficiency` attribute with Soul Speed's modifiers. The attribute map does not
    /// hold them, but its multipliers and bounds apply to them too.
    fn movement_efficiency(&self) -> f64 {
        const NAME: &str = "minecraft:movement_efficiency";
        let soul_speed = self.soul_speed.iter().copied().flatten();
        let instance = self.live.built().and_then(|map| {
            let handle = map.lookup(Some(&map.key(NAME)?))?;
            map.instance(&handle).ok()
        });
        match instance {
            Some(instance) => instance.compute_value_with(soul_speed),
            None => (self.attribute_or(NAME, 0.0) + soul_speed.sum::<f64>()).clamp(0.0, 1.0),
        }
    }

    /// `SlimeBlock.stepOn` from the stand's `Entity.applyEffectsFromBlocks`, after its travel.
    pub fn slime_step_on(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        blocks: &BoundMovementProperties,
    ) {
        self.velocity = self
            .on_blocks(world, facts, blocks)
            .slime_step(self.on_ground, self.velocity);
    }
}
