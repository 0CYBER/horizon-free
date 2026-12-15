//! Geometry used by the initial spawn and player spawn column searches.
use horizon_core::geometry::{Direction, ShapeOp, VoxelShape};

/// Respawn columns require the entire upward face, not just a nonempty shape.
pub fn full_support(shape: &VoxelShape) -> bool {
    shape.face_shape(Direction::Up).is_ok_and(|face| {
        VoxelShape::block()
            .join_is_not_empty(&face, ShapeOp::XOR)
            .is_ok_and(|differs| !differs)
    })
}

/// `PlayerSpawnFinder.fixupSpawnHeight`: rise out of obstructions, then
/// descend to the first supporting block within the level.
pub fn fixup_height(
    pos: [i32; 3],
    bottom: i32,
    top: i32,
    mut fits: impl FnMut([i32; 3]) -> bool,
) -> [i32; 3] {
    let [x, mut y, z] = pos;
    while !fits([x, y, z]) && y < top - 1 {
        y += 1;
    }
    y -= 1;
    while fits([x, y, z]) && y > bottom {
        y -= 1;
    }
    [x, y + 1, z]
}
