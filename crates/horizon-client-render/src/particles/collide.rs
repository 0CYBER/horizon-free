//! A particle's own collision step, in its own module so `particles.rs` keeps
//! its size.
use super::ParticleLevel;
use crate::collisions::SceneCollisions;
use horizon_core::geometry::{Aabb, Vec3, VoxelShape};
use horizon_world::{
    block_collision_scan::{BlockCollisionScan, scan_cells},
    collision_context::CollisionContext,
};
use std::cell::RefCell;

thread_local! {
    /// Shapes collected for one step, reused across ticks like
    /// `world_movement::MOVE_SHAPES` (which this step no longer goes through).
    static COLLIDE_SHAPES: RefCell<Vec<VoxelShape>> = const { RefCell::new(Vec::new()) };
}

impl ParticleLevel<'_> {
    /// A particle step, not an `Entity.move` (arismoko/horizon#2414): the move gate is for
    /// entities; particles borrow the collide machinery directly.
    ///
    /// This is `SceneCollisions::resolve(bb, movement, 0.0, false)` with the
    /// parts that are no-ops for a particle removed: no entity colliders and
    /// no world border (a `SceneCollisions` without a subject never supplies
    /// either), no step-up (max step 0 makes an entity's second query
    /// impossible), and no repeated `expand_towards` of the same box (the
    /// swept box is expanded once for the scan, as the layered resolve
    /// expands it several times). One collection over the swept box, then
    /// the same Y-first axis resolution `resolve_world_movement` applies.
    /// Any scan failure answers the requested movement, as `resolve`'s
    /// caller did.
    pub(super) fn collide(&self, bb: Aabb, d: [f64; 3]) -> [f64; 3] {
        let movement = Vec3::new(d[0], d[1], d[2]);
        if movement.length_squared() == 0.0 {
            return d;
        }
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.collision,
            subject: None,
        };
        let swept = bb.expand_towards(movement);
        if scene.cells_without_collision(swept) {
            return d;
        }
        let context = CollisionContext::position(bb.min_position().y);
        // The layered resolve's candidate budget: at least a million cells,
        // raised to the swept box's cell count when that is larger (or left
        // at a million when the box is not scannable, so the scan fails).
        let budget = scan_cells(swept).map_or(1_000_000, |cells| cells.max(1_000_000));
        let mut shapes = COLLIDE_SHAPES.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
        shapes.clear();
        if shapes.capacity() < 16 {
            shapes.reserve(16 - shapes.len());
        }
        let mut failed = false;
        match BlockCollisionScan::new(&mut scene, context, swept, false, budget) {
            Ok(scan) => {
                for hit in scan {
                    match hit {
                        Ok(hit) => shapes.push(hit.shape),
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
            }
            Err(_) => failed = true,
        }
        let resolved = if failed || shapes.is_empty() {
            movement
        } else {
            let mut result = [0.0; 3];
            for axis in movement.step_order() {
                let amount = movement.component(axis);
                if amount == 0.0 {
                    continue;
                }
                let moved = bb.move_by(Vec3::new(result[0], result[1], result[2]));
                result[axis as usize] = VoxelShape::collide_all(axis, moved, shapes.iter(), amount);
            }
            Vec3::new(result[0], result[1], result[2])
        };
        shapes.clear();
        if shapes.capacity() <= 256 {
            COLLIDE_SHAPES.with(|cell| *cell.borrow_mut() = shapes);
        }
        [resolved.x, resolved.y, resolved.z]
    }
}
