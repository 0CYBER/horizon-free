use super::{Aabb, Vec3, in_wall};
use horizon_core::geometry::{ShapeOp, VoxelShape};

#[test]
fn a_suffocating_partial_shape_must_reach_the_eye() {
    let slab = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
    let intersects = |x, y, z, eye: &Aabb| {
        (x, y, z) == (0, 0, 0)
            && slab
                .join_is_not_empty(&VoxelShape::from_box(*eye).unwrap(), ShapeOp::AND)
                .unwrap()
    };
    assert!(in_wall(0.6, [0.5, 0.25, 0.5], intersects));
    assert!(!in_wall(0.6, [0.5, 0.75, 0.5], intersects));
}

/// `Entity.isInWall` has no width guard (#5872): a hoglin (1.3965 wide)
/// whose eye is in a solid block, or whose 1.117-wide eye box reaches a
/// neighbouring wall column, takes in-wall damage like a narrow mob.
#[test]
fn wide_mobs_suffocate_by_the_eye_box() {
    let wall = |x: i32, y: i32, z: i32, eye: &Aabb| {
        x >= 0
            && VoxelShape::block()
                .moved(Vec3::new(f64::from(x), f64::from(y), f64::from(z)))
                .join_is_not_empty(&VoxelShape::from_box(*eye).unwrap(), ShapeOp::AND)
                .unwrap()
    };
    // Eye inside the wall: hoglin and zombie (0.6) alike.
    assert!(in_wall(1.3965, [0.5, 64.5, 0.5], wall));
    assert!(in_wall(0.6, [0.5, 64.5, 0.5], wall));
    // Eye in air at x=-0.2: the zombie's 0.48 box (-0.44..0.04) clips
    // x=0, and the hoglin's wider box does too.
    assert!(in_wall(0.6, [-0.2, 64.5, 0.5], wall));
    // At x=-0.3 the zombie's box (-0.54..-0.06) clears the wall; the
    // hoglin's half-width 0.5586 (-0.8586..0.2586) does not.
    assert!(!in_wall(0.6, [-0.3, 64.5, 0.5], wall));
    assert!(in_wall(1.3965, [-0.3, 64.5, 0.5], wall));
    // Open air.
    assert!(!in_wall(1.3965, [-3.0, 64.5, 0.5], wall));
    // A box edge exactly on the wall face only touches it.
    assert!(!in_wall(1.0, [-0.4, 64.5, 0.5], wall));
}
