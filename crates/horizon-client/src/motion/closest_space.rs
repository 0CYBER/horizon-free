//! `LocalPlayer.moveTowardsClosestSpace`: the push out of a wall the player's body is in. The
//! game's player, its replay of each guest, and a flag window played again all take it from here.
use crate::{mobs::suffocation::suffocating_shape_intersects, motion::PlayerMotion, world::World};
use horizon_core::{geometry::Aabb, jmath::Floor, position::BlockPos};
use horizon_world::suffocation::SuffocationRegistry;

mod columns;

/// `CollisionGetter.collidesWithSuffocatingBlock` for the player's deflated column:
/// skip excluded cells and test each remaining block's suffocation predicate and
/// collision shape. `columns::nudge` also checks the mover's filtered mod boxes,
/// never vanilla entity boxes.
pub fn closest_space_nudge(
    p: &PlayerMotion,
    world: &World,
    suffocation: &SuffocationRegistry<'_>,
    mod_boxes: &[Aabb],
) -> [Option<f64>; 2] {
    columns::nudge(
        p.position,
        p.dimensions.width,
        p.bounds(),
        mod_boxes,
        |x, z, area| {
            let y0 = area.min_position().y.floor_i32();
            let y1 = area.max_position().y.floor_i32();
            (y0..=y1).any(|y| {
                !p.collision_exclusions.spares(BlockPos::new(x, y, z))
                    && suffocating_shape_intersects(world, suffocation, [x, y, z], area)
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity_anim::ShulkerStatus;
    use crate::mobs::suffocation::in_wall;
    use horizon_core::geometry::Vec3;

    /// One block at (3, 64, 5) in an otherwise empty scene; `open` gives it an opened lid.
    fn scene(fixture: &crate::test_fixtures::Vanilla, block: &str, open: bool) -> World {
        let mut world = World::test_scene(&fixture.assets, &fixture.render, 1).unwrap();
        let state = fixture.assets.registry.default_state(block).unwrap();
        world.set(3, 64, 5, state).unwrap();
        if open {
            let lid = world.shulkers.entry([3, 64, 5]).or_default();
            lid.status = ShulkerStatus::Opened;
            (lid.progress, lid.progress_old) = (1.0, 1.0);
        }
        world
    }

    /// #16643: `isSuffocating` is each block's own predicate, not a full render cube. A closed
    /// shulker box (`noOcclusion`), farmland, a dirt path (15/16 tall), soul sand and mud
    /// (14/16) suffocate as stone does; glass and an opened shulker box never. The block's
    /// collision shape must still reach the box: the eyes 1/16 above farmland's top are free,
    /// and a body standing on it is not pushed.
    #[test]
    #[ignore = "daily"]
    fn every_suffocating_block_hurts_the_eyes_and_pushes_the_body_out() {
        let Some(fixture) = crate::test_fixtures::vanilla() else {
            return;
        };
        let eyes_in = |world: &World, eye_y: f64| {
            in_wall(0.6, [3.5, eye_y, 5.5], |x, y, z, bounds| {
                suffocating_shape_intersects(world, &fixture.suffocation, [x, y, z], bounds)
            })
        };
        let pushed = |world: &World, feet_y: f64| {
            let body = PlayerMotion::new(&fixture.motion, Vec3::new(3.5, feet_y, 5.5)).unwrap();
            closest_space_nudge(&body, world, &fixture.suffocation, &[]) != [None, None]
        };
        for (block, top) in [
            ("minecraft:stone", 1.0),
            ("minecraft:shulker_box", 1.0),
            ("minecraft:red_shulker_box", 1.0),
            ("minecraft:farmland", 15.0 / 16.0),
            ("minecraft:dirt_path", 15.0 / 16.0),
            ("minecraft:soul_sand", 14.0 / 16.0),
            ("minecraft:mud", 14.0 / 16.0),
        ] {
            let world = scene(fixture, block, false);
            let eye = 64.0 + top - 1.0 / 32.0;
            assert!(eyes_in(&world, eye), "{block}: the eyes just under its top");
            assert!(
                !eyes_in(&world, 64.0 + top + 1.0 / 32.0),
                "{block}: just above"
            );
            assert!(pushed(&world, 64.0), "{block}: a body inside is pushed out");
            assert!(!pushed(&world, 64.0 + top), "{block}: a body on top is not");
        }
        for (block, open) in [("minecraft:glass", false), ("minecraft:shulker_box", true)] {
            let world = scene(fixture, block, open);
            assert!(
                !eyes_in(&world, 64.5),
                "{block} (open: {open}) does not suffocate"
            );
            assert!(
                !pushed(&world, 64.0),
                "{block} (open: {open}) does not push"
            );
        }
    }
}
