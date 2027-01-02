//! A dropped item's construction and its fall distance (`Entity.fallDistance`).
use super::{ItemEntity, ItemStep};
use crate::items::ItemStack;
use horizon_core::geometry::Vec3;

impl ItemStep {
    /// `applyEffectsFromBlocks` sums the recorded `to.y - from.y` in double.
    /// Rounding happens at the item's height. An unapplied move adds nothing.
    pub(super) fn fall_dy(&self) -> f64 {
        match self.fall_move {
            Some((from, moved, true)) => (from.y + moved.y) - from.y,
            _ => 0.0,
        }
    }
}

impl ItemEntity {
    /// A fresh `ItemEntity` at `position` moving at `velocity`: full health,
    /// no age, delay or owner, not yet ticked.
    pub fn new(id: u32, stack: ItemStack, position: Vec3, velocity: Vec3, bob_offset: f32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            health: 5,
            destroyed: false,
            fire_ticks: 0,
            thrower: None,
            target: None,
            id,
            stack,
            position,
            previous: position,
            velocity,
            on_ground: false,
            support: Default::default(),
            vertical_collision: false,
            horizontal_collision: false,
            fall_distance: 0.0,
            age: 0,
            pickup_delay: 0,
            bob_offset,
            ticks: 0,
            needs_sync: false,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            // The caller gives it the own random that drew its UUID and bobOffs.
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            size_answer: None,
            last_move: None,
        }
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage` after the item's move: `reset_clip` is the cast
    /// of a move of a block or more over fall-resetting blocks and water
    /// (the fall it leaves), then the drop adds to the fall in double and
    /// the whole fall scales by the fluids multiplier (water zeroes it),
    /// and the fall ends on the ground. Returns the fall it landed with, if
    /// it landed after one: the block's `fallOn` is the caller's.
    pub fn check_fall(
        &mut self,
        step: &mut ItemStep,
        reset_clip: impl FnOnce(f64, Vec3, Vec3) -> f64,
    ) -> Option<f64> {
        let Some((from, moved, applied)) = step.fall_move else {
            // An idle item can have landed with a saved fall and no move.
            return step.landed.map(|(_, distance)| distance);
        };
        self.fall_distance = if applied {
            reset_clip(step.prior_fall, from, moved)
        } else {
            step.prior_fall
        };
        let fall_dy = step.fall_dy();
        if fall_dy < 0.0 {
            self.fall_distance -= fall_dy;
        }
        if self.was_touching_water || step.touched_water {
            self.fall_distance *= 0.0;
        }
        let landed = (self.on_ground && self.fall_distance > 0.0).then_some(self.fall_distance);
        if self.on_ground {
            step.landed = step
                .landed
                .and_then(|(at, _)| landed.map(|fall| (at, fall)));
            self.fall_distance = 0.0;
        }
        landed
    }
    /// `Entity.baseTick`: lava halves the fall each tick.
    pub fn lava_fall(&mut self, in_lava: bool) {
        if in_lava {
            self.fall_distance *= 0.5;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::position::BlockPos;

    #[test]
    fn clipping_a_reset_block_resets_before_the_move_and_landing_notice() {
        let mut item = ItemEntity::new(
            1,
            ItemStack::new("minecraft:stone", 1),
            Vec3::ZERO,
            Vec3::ZERO,
            0.0,
        );
        item.on_ground = true;
        let mut step = ItemStep {
            old_velocity: Vec3::ZERO,
            landed: Some((BlockPos::new(0, 0, 0), 12.0)),
            movement: Some(Vec3::new(0.0, -2.0, 0.0)),
            vertical_contact: None,
            fall_move: Some((Vec3::new(0.5, 3.0, 0.5), Vec3::new(0.0, -2.0, 0.0), true)),
            prior_fall: 10.0,
            touched_water: false,
        };
        item.check_fall(&mut step, |fall, _, _| {
            assert_eq!(fall, 10.0);
            0.0
        });
        assert_eq!(step.landed(), Some((BlockPos::new(0, 0, 0), 2.0)));
        assert_eq!(item.fall_distance, 0.0);
    }

    /// Vanilla 26.4.1's saved `fall_distance` of an item thrown up at 0.2 from
    /// y 300, five ticks in (#28720): the movement's own sum ends in `1502`.
    #[test]
    fn the_fall_is_the_difference_of_the_positions() {
        let mut item = ItemEntity::new(
            1,
            ItemStack::new("minecraft:stone", 1),
            Vec3::ZERO,
            Vec3::ZERO,
            0.0,
        );
        let (mut y, mut velocity) = (300.0, 0.2);
        for _ in 0..5 {
            velocity -= 0.04;
            let moved = Vec3::new(0.0, velocity, 0.0);
            let mut step = ItemStep {
                old_velocity: Vec3::ZERO,
                landed: None,
                movement: Some(moved),
                vertical_contact: None,
                fall_move: Some((Vec3::new(0.5, y, 0.5), moved, true)),
                prior_fall: item.fall_distance,
                touched_water: false,
            };
            item.check_fall(&mut step, |fall, _, _| fall);
            y += velocity;
            velocity *= f64::from(0.98_f32);
        }
        assert_eq!(item.fall_distance, 0.007_684_767_367_322_82);
    }
}
