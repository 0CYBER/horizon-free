//! What the block under a boat, a minecart or an armor stand does to its speed: the bounce of
//! `Entity.restituteMovementAfterCollisions` and the drag of `SlimeBlock.stepOn`.
use super::slime_step_on_scale;
use crate::{
    blocks::BlockFacts,
    motion::{block_support_at, legacy_block_support_at},
    world::World,
};
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_world::{
    entity_move::horizontal_axis_blocked,
    movement_properties::BoundMovementProperties,
    movement_restitution::{RestitutionInput, RestitutionWorld, restitute_movement},
    movement_support::MOVEMENT_SUPPORT_OFFSET,
    registry::BlockStateId,
};

/// A body after its move: where it stands, and what its class answers about a bounce.
#[derive(Clone, Copy)]
pub struct BodyOnBlocks<'a> {
    pub world: &'a World,
    pub facts: &'a BlockFacts,
    pub blocks: &'a BoundMovementProperties,
    pub position: Vec3,
    pub support: Option<BlockPos>,
}

/// The class's own part of a bounce.
#[derive(Clone, Copy)]
pub struct BounceRules {
    /// `Entity.getEffectiveGravity`.
    pub gravity: f64,
    /// `Entity.getAirDrag`.
    pub air_drag: f32,
    /// `Entity.getEntityBounciness`.
    pub bounciness: f64,
    /// A `LivingEntity` gets the block's whole bounce, anything else 0.8 of it.
    pub living: bool,
}

impl BodyOnBlocks<'_> {
    /// `Entity.restituteMovementAfterCollisions`: the `velocity` left after a move of `wanted`
    /// that the collisions cut to `moved`. A blocked axis stops, or bounces on slime and beds.
    pub fn restitute(self, rules: BounceRules, velocity: Vec3, wanted: Vec3, moved: Vec3) -> Vec3 {
        let collided_x = horizontal_axis_blocked(wanted.x, moved.x);
        let collided_z = horizontal_axis_blocked(wanted.z, moved.z);
        let vertical_collision = wanted.y != moved.y;
        if !(vertical_collision || collided_x || collided_z) {
            return velocity;
        }
        let on = legacy_block_support_at(self.world, self.blocks, self.position, self.support);
        let mut body = Bounce {
            on: self,
            rules,
            velocity,
        };
        let input = RestitutionInput {
            block: self.world.block(on.x, on.y, on.z),
            collided_x,
            collided_z,
            vertical_collision,
            collision_below: vertical_collision && wanted.y < 0.0,
            living: rules.living,
            resolved_movement: moved,
            // Only `Block.bounceOn` reads it, and `bounce_on` below does nothing with it.
            fall_distance: 0.0,
        };
        let Ok(()) = restitute_movement(&mut body, input);
        body.velocity
    }

    /// `SlimeBlock.stepOn`, for one `Entity.applyEffectsFromBlocks` of a body on the ground:
    /// what is left of its `velocity`. None of these bodies ever steps carefully.
    pub fn slime_step(self, on_ground: bool, mut velocity: Vec3) -> Vec3 {
        if !on_ground {
            return velocity;
        }
        let on = legacy_block_support_at(self.world, self.blocks, self.position, self.support);
        let name = &*self.facts.get(self.world.block(on.x, on.y, on.z)).name;
        if name == "minecraft:slime_block"
            && let Some(scale) = slime_step_on_scale(velocity.y)
        {
            velocity.x *= scale;
            velocity.z *= scale;
        }
        velocity
    }
}

struct Bounce<'a> {
    on: BodyOnBlocks<'a>,
    rules: BounceRules,
    velocity: Vec3,
}

/// A state outside the registry has no bounce, as in the mobs' restitution.
impl RestitutionWorld for Bounce<'_> {
    type Error = std::convert::Infallible;
    /// `isSuppressingBounce` is the entity's own shift key, which none of them holds.
    fn suppressing_bounce(&mut self) -> Result<bool, Self::Error> {
        Ok(false)
    }
    fn entity_bounciness(&mut self) -> Result<f64, Self::Error> {
        Ok(self.rules.bounciness)
    }
    fn velocity(&mut self) -> Result<Vec3, Self::Error> {
        Ok(self.velocity)
    }
    fn effective_gravity(&mut self) -> Result<f64, Self::Error> {
        Ok(self.rules.gravity)
    }
    fn block_suppresses_bounce(&mut self, block: BlockStateId) -> Result<bool, Self::Error> {
        Ok(self
            .on
            .blocks
            .get(block)
            .is_ok_and(|block| block.suppresses_bounce))
    }
    fn block_bounce_restitution(&mut self, block: BlockStateId) -> Result<f32, Self::Error> {
        Ok(self
            .on
            .blocks
            .get(block)
            .map_or(0.0, |block| block.coefficients.bounce_restitution))
    }
    fn air_drag(&mut self) -> Result<f32, Self::Error> {
        Ok(self.rules.air_drag)
    }
    fn movement_support_position(&mut self) -> Result<BlockPos, Self::Error> {
        let BodyOnBlocks {
            world,
            blocks,
            position,
            support,
            ..
        } = self.on;
        Ok(block_support_at(
            world,
            blocks,
            position,
            support,
            MOVEMENT_SUPPORT_OFFSET,
        ))
    }
    /// Only a shelf mushroom's sound, which no entity of this kind plays yet.
    fn bounce_on(
        &mut self,
        _: BlockStateId,
        _: BlockPos,
        _: f64,
        movement: Vec3,
    ) -> Result<Vec3, Self::Error> {
        Ok(movement)
    }
    /// The `minecraft:bounce` vibration is not posted for these bodies yet, nor for mobs.
    fn bounce_event(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
    /// `Entity.syncPosition`: the trackers of these bodies keep no such flag.
    fn mark_position_for_sync(&mut self) {}
    fn set_velocity(&mut self, velocity: Vec3) -> Result<(), Self::Error> {
        self.velocity = velocity;
        Ok(())
    }
}
