//! `LocalPlayer.moveTowardsClosestSpace`: the push out of a wall the player's body is in. The
//! game's player, its replay of each guest, and a flag window played again all take it from here.
use crate::{mobs::suffocation::suffocating_shape_intersects, motion::PlayerMotion, world::World};
use horizon_core::{
    geometry::{Aabb, Vec3},
    jmath::Floor,
    position::BlockPos,
};
use horizon_world::suffocation::SuffocationRegistry;

/// `LocalPlayer.moveTowardsClosestSpace` at the body's four corners (aiStep, unless a spectator or a
/// passenger): a corner inside a suffocating block sets a 0.1 speed towards the nearest side that is
/// free, on that side's axis; a later corner overwrites an earlier one. A corner's column is
/// "inside" as `LocalPlayer.suffocatesAt` has it: the column's cell spanning the body's height,
/// deflated by 1e-7, shares volume with the collision shape of a block that `isSuffocating`
/// (`CollisionGetter.collidesWithSuffocatingBlock`): a closed shulker box, farmland, a dirt path,
/// soul sand and mud too, glass and an open shulker box never. Outside the player's collision
/// exclusions (arismoko/horizon#3717). A block whose block entity published its collision
/// (`BlockEntityShapes`) answers with that shape.
pub fn closest_space_nudge(
    p: &PlayerMotion,
    world: &World,
    suffocation: &SuffocationRegistry<'_>,
) -> [Option<f64>; 2] {
    use horizon_core::geometry::Axis;
    let mut out = [None; 2];
    let body = p.bounds();
    let (min_y, max_y) = (body.min(Axis::Y), body.max(Axis::Y));
    let suffocates_at = |x: i32, z: i32| {
        let (x0, z0) = (f64::from(x), f64::from(z));
        let area = Aabb::new(
            Vec3::new(x0 + 1.0e-7, min_y + 1.0e-7, z0 + 1.0e-7),
            Vec3::new(x0 + 1.0 - 1.0e-7, max_y - 1.0e-7, z0 + 1.0 - 1.0e-7),
        );
        let (y0, y1) = ((min_y + 1.0e-7).floor_i32(), (max_y - 1.0e-7).floor_i32());
        (y0..=y1).any(|y| {
            !p.collision_exclusions.spares(BlockPos::new(x, y, z))
                && suffocating_shape_intersects(world, suffocation, [x, y, z], &area)
        })
    };
    let side = f64::from(p.dimensions.width) * 0.35;
    let (px, pz) = (p.position.x, p.position.z);
    for (x, z) in [
        (px - side, pz + side),
        (px - side, pz - side),
        (px + side, pz - side),
        (px + side, pz + side),
    ] {
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        if !suffocates_at(bx, bz) {
            continue;
        }
        let (xd, zd) = (x - f64::from(bx), z - f64::from(bz));
        // WEST, EAST, NORTH, SOUTH: (axis, step, distance to that edge).
        let mut closest = 1.797_693_134_862_315_7e308; // Double.MAX_VALUE
        let mut chosen = None;
        for (axis, step, distance) in [(0, -1, xd), (0, 1, 1.0 - xd), (1, -1, zd), (1, 1, 1.0 - zd)]
        {
            let (nx, nz) = if axis == 0 {
                (bx + step, bz)
            } else {
                (bx, bz + step)
            };
            if distance < closest && !suffocates_at(nx, nz) {
                closest = distance;
                chosen = Some((axis, step));
            }
        }
        if let Some((axis, step)) = chosen {
            out[axis] = Some(0.1 * f64::from(step));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity_anim::ShulkerStatus;
    use crate::mobs::suffocation::in_wall;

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
            closest_space_nudge(&body, world, &fixture.suffocation) != [None, None]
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
