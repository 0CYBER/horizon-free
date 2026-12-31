use super::*;

const BORDER: BorderBounds = BorderBounds {
    min_x: -1.0e6,
    min_z: -1.0e6,
    max_x: 1.0e6,
    max_z: 1.0e6,
};

/// A level of full blocks at `solid`; every other cell is air.
fn shapes(solid: &[(i32, i32, i32)]) -> impl FnMut(BlockPos) -> Option<VoxelShape> + '_ {
    move |p| {
        if solid.contains(&(p.x, p.y, p.z)) {
            VoxelShape::from_box(Aabb::block(p)).ok()
        } else {
            None
        }
    }
}

/// `level.noCollision(box)` over the same cells the search reads.
fn free(solid: &[(i32, i32, i32)], b: Aabb) -> bool {
    !solid
        .iter()
        .any(|&(x, y, z)| Aabb::block(BlockPos::new(x, y, z)).intersects(b))
}

#[test]
fn an_orb_spawned_in_a_block_moves_to_a_free_box() {
    // One block at y 0..1 and an orb standing in its upper half, as a mob
    // killed inside one leaves it: its box overlaps the block by 0.1.
    let solid = [(0, 0, 0)];
    let at = Vec3::new(0.5, 0.9, 0.5);
    let moved = ExperienceOrb::unstuck(at, &BORDER, shapes(&solid)).expect("the orb moves");
    // The nearest free box sits on the block's top face.
    assert_eq!(moved, Vec3::new(0.5, 1.0, 0.5));
    assert!(!ExperienceOrb::box_at(moved).intersects(Aabb::block(BlockPos::new(0, 0, 0))));
}

#[test]
fn an_orb_in_open_air_keeps_its_position() {
    let solid = [(0, 0, 0)];
    let at = Vec3::new(0.5, 2.0, 0.5);
    assert!(free(&solid, ExperienceOrb::box_at(at)));
    // Nothing to move for: the spawn sites keep the position as given.
    assert_eq!(ExperienceOrb::unstuck(at, &BORDER, shapes(&solid)), None);
}
