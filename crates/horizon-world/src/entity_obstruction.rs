//! Entity obstruction against a voxel shape. Entity storage, lifecycle and
//! vehicle-tree maintenance supply the immutable candidate snapshots here.
use horizon_core::geometry::{Aabb, ShapeError, ShapeOp, VoxelShape};

/// Object identity within the caller's entity snapshot, including its generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityIdentity(pub u64);
#[derive(Clone, Copy, Debug)]
pub struct ObstructionEntity {
    pub identity: EntityIdentity,
    pub root_vehicle: EntityIdentity,
    pub bounds: Aabb,
    pub removed: bool,
    pub spectator: bool,
    pub blocks_building: bool,
}
pub trait EntityObstructionWorld {
    type Error;
    /// Preserve native query order. Implementations may return a broad-phase
    /// superset: exclusion, spectator and exact AABB filters are enforced below.
    fn obstruction_candidates(
        &mut self,
        excluded: Option<EntityIdentity>,
        bounds: Aabb,
    ) -> Result<Vec<ObstructionEntity>, Self::Error>;
}
#[derive(Debug)]
pub enum ObstructionError<E> {
    World(E),
    Shape(ShapeError),
}
impl<E: std::fmt::Display> std::fmt::Display for ObstructionError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::World(e) => e.fmt(f),
            Self::Shape(e) => e.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for ObstructionError<E> {}

/// Whether `shape` overlaps `bounds`
/// (`Shapes.joinIsNotEmpty(shape, Shapes.create(bounds), BooleanOp.AND)`).
/// Returns `Err(ShapeError)` when the merged grid exceeds the shape size limit.
pub fn shape_meets_box(shape: &VoxelShape, bounds: Aabb) -> Result<bool, ShapeError> {
    let Some(shape_bounds) = shape.bounds() else {
        return Ok(false);
    };
    if !bounds.intersects(shape_bounds) {
        return Ok(false);
    }
    let other = VoxelShape::from_box(bounds)?;
    shape.join_is_not_empty(&other, ShapeOp::AND)
}

pub fn is_unobstructed<W: EntityObstructionWorld>(
    world: &mut W,
    excluded: Option<&ObstructionEntity>,
    shape: &VoxelShape,
) -> Result<bool, ObstructionError<W::Error>> {
    let Some(bounds) = shape.bounds() else {
        return Ok(true);
    };
    let candidates = world
        .obstruction_candidates(excluded.map(|e| e.identity), bounds)
        .map_err(ObstructionError::World)?;
    for entity in candidates {
        if excluded.is_some_and(|e| e.identity == entity.identity)
            || entity.spectator
            || !entity.bounds.intersects(bounds)
        {
            continue;
        }
        if entity.removed
            || !entity.blocks_building
            || excluded.is_some_and(|e| e.root_vehicle == entity.root_vehicle)
        {
            continue;
        }
        if shape_meets_box(shape, entity.bounds).map_err(ObstructionError::Shape)? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    #[test]
    fn shape_meets_box_tests_exact_shape_overlap() {
        let lower_slab = VoxelShape::from_box(Aabb::new(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.5, 1.0),
        ))
        .unwrap();
        let above = Aabb::new(Vec3::new(0.2, 0.5, 0.2), Vec3::new(0.8, 1.8, 0.8));
        let inside = Aabb::new(Vec3::new(0.2, 0.4, 0.2), Vec3::new(0.8, 1.8, 0.8));
        assert_eq!(shape_meets_box(&lower_slab, above), Ok(false));
        assert_eq!(shape_meets_box(&lower_slab, inside), Ok(true));
        assert_eq!(shape_meets_box(&VoxelShape::empty(), inside), Ok(false));
    }

    #[test]
    fn a_blocker_whose_join_exceeds_the_grid_limit_is_an_error_not_clear() {
        let axis: Vec<f64> = (0..=1024).map(|i| f64::from(i) / 1024.0).collect();
        let mut occupied = vec![false; 1024 * 1024];
        occupied[0] = true;
        occupied[1024 * 1024 - 1] = true;
        let shape = VoxelShape::from_grid([axis.clone(), axis, vec![0.0, 1.0]], &occupied).unwrap();
        let err = shape_meets_box(
            &shape,
            Aabb::new(Vec3::new(0.0, 0.0, 0.25), Vec3::new(1.0, 1.0, 0.75)),
        );
        assert_eq!(err, Err(ShapeError::TooLarge));
    }
}
