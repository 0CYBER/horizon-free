//! Block-local voxel shapes and vanilla's shape algebra (`VoxelShape`, `Shapes`).
//!
//! Building and combining shapes works on discrete voxel grids, so a block should
//! build each state's shape once (at declaration time or when its state changes)
//! rather than per query.
use crate::BlockHit;
use horizon_core::geometry::{Aabb, ShapeError, Vec3 as CoreVec3, VoxelShape as CoreVoxelShape};
use horizon_core::position::BlockPos;
use std::fmt;

pub use horizon_core::geometry::{Axis, ShapeOp, ShapeRotation};

/// Why a [`VoxelShape`] could not be constructed or combined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum VoxelShapeError {
    /// A box coordinate was `NaN` or infinite.
    NonFinite,
    /// A box had `min > max` on at least one axis.
    InvertedBounds,
    /// The discrete grid exceeded the maximum supported cell count.
    TooLarge,
    /// A boolean operation maps two empty cells to occupied, producing an unbounded volume.
    UnboundedVolume,
    /// The underlying discrete shape coordinates or bounds were invalid.
    InvalidShape,
}

impl fmt::Display for VoxelShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite => write!(f, "voxel shape box coordinate is not finite"),
            Self::InvertedBounds => write!(f, "voxel shape box has min > max"),
            Self::TooLarge => write!(f, "voxel shape grid exceeds maximum cell count"),
            Self::UnboundedVolume => {
                write!(f, "boolean shape operation produces an unbounded volume")
            }
            Self::InvalidShape => write!(f, "invalid voxel shape coordinates or bounds"),
        }
    }
}

impl std::error::Error for VoxelShapeError {}

impl From<ShapeError> for VoxelShapeError {
    fn from(error: ShapeError) -> Self {
        match error {
            ShapeError::TooLarge => Self::TooLarge,
            ShapeError::UnboundedBoolean => Self::UnboundedVolume,
            ShapeError::InvalidCoordinates
            | ShapeError::InvalidOccupancy
            | ShapeError::InvalidBounds => Self::InvalidShape,
        }
    }
}

/// An immutable block-local voxel shape (`VoxelShape`), backed by vanilla's
/// discrete grid representation.
///
/// Use [`VoxelShape::join`] (or batched [`VoxelShape::join_unoptimized`] +
/// [`VoxelShape::optimize`]), [`VoxelShape::rotate`], and [`VoxelShape::clip`]
/// to construct and ray-test block geometries. Clipping one shape to an AABB is
/// `shape.join(&VoxelShape::try_from_box(bounds)?, ShapeOp::AND)`.
// no wire: mod-side value type backed by horizon_core::geometry::VoxelShape; shapes cross the host boundary as box lists.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct VoxelShape {
    inner: CoreVoxelShape,
}

impl VoxelShape {
    /// The empty shape (`Shapes.empty()`).
    pub fn empty() -> Self {
        Self {
            inner: CoreVoxelShape::empty(),
        }
    }

    /// The full unit cube `[0, 0, 0]..=[1, 1, 1]` (`Shapes.block()`).
    pub fn full_cube() -> Self {
        Self {
            inner: CoreVoxelShape::block(),
        }
    }

    /// Builds a shape from one box `[min_x, min_y, min_z, max_x, max_y, max_z]`
    /// in block units (`Shapes.create(AABB)`).
    ///
    /// Thin boxes with any axis shorter than `1e-7` simplify to [`VoxelShape::empty`].
    /// Refuses non-finite coordinates (`NaN` or `±inf`) and inverted bounds (`min > max`).
    pub fn try_from_box(bounds: [f64; 6]) -> Result<Self, VoxelShapeError> {
        if bounds.iter().any(|v| !v.is_finite()) {
            return Err(VoxelShapeError::NonFinite);
        }
        if bounds[0] > bounds[3] || bounds[1] > bounds[4] || bounds[2] > bounds[5] {
            return Err(VoxelShapeError::InvertedBounds);
        }
        let aabb = Aabb::new(
            CoreVec3::new(bounds[0], bounds[1], bounds[2]),
            CoreVec3::new(bounds[3], bounds[4], bounds[5]),
        );
        Ok(Self {
            inner: CoreVoxelShape::from_box(aabb)?,
        })
    }

    /// Builds a shape as the optimized union of `boxes`, each `[min_x, min_y, min_z, max_x, max_y, max_z]`.
    pub fn try_from_boxes(boxes: &[[f64; 6]]) -> Result<Self, VoxelShapeError> {
        match boxes {
            [] => Ok(Self::empty()),
            [single] => Self::try_from_box(*single),
            many => {
                let mut acc = Self::empty();
                for &bounds in many {
                    let part = Self::try_from_box(bounds)?;
                    acc = acc.join_unoptimized(&part, ShapeOp::OR)?;
                }
                acc.optimize()
            }
        }
    }

    /// Whether the shape has no occupied cells (`VoxelShape.isEmpty`).
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// The greedy-decomposed AABBs `[min_x, min_y, min_z, max_x, max_y, max_z]` (`VoxelShape.toAabbs`).
    pub fn boxes(&self) -> Vec<[f64; 6]> {
        self.inner
            .boxes()
            .iter()
            .copied()
            .map(aabb_to_array)
            .collect()
    }

    /// The overall bounding box `[min_x, min_y, min_z, max_x, max_y, max_z]`, or `None` if empty.
    pub fn bounds(&self) -> Option<[f64; 6]> {
        self.inner.bounds().map(aabb_to_array)
    }

    /// Minimum occupied coordinate along `axis`, or `+inf` if empty (`VoxelShape.min`).
    pub fn min(&self, axis: Axis) -> f64 {
        self.inner.min(axis)
    }

    /// Maximum occupied coordinate along `axis`, or `-inf` if empty (`VoxelShape.max`).
    pub fn max(&self, axis: Axis) -> f64 {
        self.inner.max(axis)
    }

    /// Combines `self` and `other` with `op` and simplifies the result (`Shapes.join`).
    ///
    /// Refuses operations where `op.apply(false, false)` is `true` with
    /// [`VoxelShapeError::UnboundedVolume`].
    pub fn join(&self, other: &Self, op: ShapeOp) -> Result<Self, VoxelShapeError> {
        Ok(Self {
            inner: self.inner.join(&other.inner, op)?,
        })
    }

    /// Combines `self` and `other` with `op` without simplifying (`Shapes.joinUnoptimized`).
    ///
    /// Useful when combining many shapes in a batch before calling [`VoxelShape::optimize`] once.
    pub fn join_unoptimized(&self, other: &Self, op: ShapeOp) -> Result<Self, VoxelShapeError> {
        Ok(Self {
            inner: self.inner.join_unoptimized(&other.inner, op)?,
        })
    }

    /// Simplifies the shape (`VoxelShape.optimize`), dropping sub-`1e-7` thin boxes
    /// and snapping near-1/8 unit-cube bounds.
    pub fn optimize(&self) -> Result<Self, VoxelShapeError> {
        Ok(Self {
            inner: self.inner.optimized()?,
        })
    }

    /// Rotates or reflects the shape about the block's centre `(0.5, 0.5, 0.5)` (`Shapes.rotate`).
    pub fn rotate(&self, rotation: ShapeRotation) -> Result<Self, VoxelShapeError> {
        Ok(Self {
            inner: self.inner.rotated(rotation)?,
        })
    }

    /// Ray-tests the world-space segment `from..=to` against this block-local shape placed at
    /// `block` (`VoxelShape.clip`).
    ///
    /// Returns the first entry [`BlockHit`], or `None` when the segment misses or is shorter
    /// than `1e-7`. Inside hits probe and return `from + (to - from) * 0.001`.
    pub fn clip(&self, from: [f64; 3], to: [f64; 3], block: [i32; 3]) -> Option<BlockHit> {
        let hit = self.inner.clip(
            CoreVec3::new(from[0], from[1], from[2]),
            CoreVec3::new(to[0], to[1], to[2]),
            BlockPos::new(block[0], block[1], block[2]),
        )?;
        Some(BlockHit::new(
            hit.location.components(),
            hit.direction.normal(),
            hit.inside,
        ))
    }
}

fn aabb_to_array(aabb: Aabb) -> [f64; 6] {
    [
        aabb.min(Axis::X),
        aabb.min(Axis::Y),
        aabb.min(Axis::Z),
        aabb.max(Axis::X),
        aabb.max(Axis::Y),
        aabb.max(Axis::Z),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_keeps_the_cells_its_operation_names() {
        let left = VoxelShape::try_from_box([0.0, 0.0, 0.0, 0.75, 1.0, 1.0]).unwrap();
        let right = VoxelShape::try_from_box([0.25, 0.0, 0.0, 1.0, 1.0, 1.0]).unwrap();

        let union = left.join(&right, ShapeOp::OR).unwrap();
        assert_eq!(union.boxes(), vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);

        let inter = left.join(&right, ShapeOp::AND).unwrap();
        assert_eq!(inter.boxes(), vec![[0.25, 0.0, 0.0, 0.75, 1.0, 1.0]]);

        let only_first = left.join(&right, ShapeOp::ONLY_FIRST).unwrap();
        assert_eq!(only_first.boxes(), vec![[0.0, 0.0, 0.0, 0.25, 1.0, 1.0]]);

        let only_second = left.join(&right, ShapeOp::ONLY_SECOND).unwrap();
        assert_eq!(only_second.boxes(), vec![[0.75, 0.0, 0.0, 1.0, 1.0, 1.0]]);

        let xor = left.join(&right, ShapeOp::XOR).unwrap();
        assert_eq!(
            xor.boxes(),
            vec![
                [0.0, 0.0, 0.0, 0.25, 1.0, 1.0],
                [0.75, 0.0, 0.0, 1.0, 1.0, 1.0],
            ]
        );

        let batched = left
            .join_unoptimized(&right, ShapeOp::OR)
            .unwrap()
            .optimize()
            .unwrap();
        assert_eq!(batched.boxes(), vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);

        // Truth table with (false, false) => true is unbounded and refused.
        let unbounded = ShapeOp::from_truth_table(1);
        assert_eq!(
            left.join(&right, unbounded).unwrap_err(),
            VoxelShapeError::UnboundedVolume
        );
    }

    #[test]
    fn rotate_turns_the_box_about_the_block_centre() {
        let rot_y =
            ShapeRotation::try_new([Axis::Z, Axis::Y, Axis::X], [true, false, false]).unwrap();
        let corner = VoxelShape::try_from_box([0.0, 0.0, 0.0, 0.5, 1.0, 0.25]).unwrap();
        let turned = corner.rotate(rot_y).unwrap();
        assert_eq!(turned.boxes(), vec![[0.75, 0.0, 0.0, 1.0, 1.0, 0.5]]);

        // Regression: flipping [-2^53, -2^53 + 1] on X rounds to tied bounds and optimizes cleanly.
        let flip_x =
            ShapeRotation::try_new([Axis::X, Axis::Y, Axis::Z], [true, false, false]).unwrap();
        let extreme = VoxelShape::try_from_box([
            -9007199254740992.0,
            0.0,
            0.0,
            -9007199254740991.0,
            1.0,
            1.0,
        ])
        .unwrap();
        let flipped = extreme.rotate(flip_x).unwrap();
        assert!(flipped.optimize().unwrap().is_empty());
        assert_eq!(
            flipped
                .join(&VoxelShape::full_cube(), ShapeOp::OR)
                .unwrap()
                .boxes(),
            vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
        );
    }

    #[test]
    fn clip_reports_where_the_segment_enters_the_shape() {
        let cube = VoxelShape::full_cube();

        // Entry hit from +X into [0, 0, 0].
        let entry = cube
            .clip([2.0, 0.5, 0.5], [0.5, 0.5, 0.5], [0, 0, 0])
            .unwrap();
        assert_eq!(entry, BlockHit::new([1.0, 0.5, 0.5], [1, 0, 0], false));

        // Inside hit: nudged along delta by 0.001 with opposite approximate face.
        let inside = cube
            .clip([0.25, 0.25, 0.25], [1.5, 0.25, 0.25], [0, 0, 0])
            .unwrap();
        assert_eq!(
            inside,
            BlockHit::new([0.25125, 0.25, 0.25], [-1, 0, 0], true)
        );

        // Miss above the block.
        assert_eq!(cube.clip([0.0, 2.0, 0.5], [1.0, 2.0, 0.5], [0, 0, 0]), None);

        // Empty shape always misses.
        assert_eq!(
            VoxelShape::empty().clip([2.0, 0.5, 0.5], [-1.0, 0.5, 0.5], [0, 0, 0]),
            None
        );
    }

    #[test]
    fn invalid_boxes_are_refused_without_panicking() {
        assert_eq!(
            VoxelShape::try_from_box([f64::NAN, 0.0, 0.0, 1.0, 1.0, 1.0]).unwrap_err(),
            VoxelShapeError::NonFinite
        );
        assert_eq!(
            VoxelShape::try_from_box([0.0, f64::INFINITY, 0.0, 1.0, 1.0, 1.0]).unwrap_err(),
            VoxelShapeError::NonFinite
        );
        assert_eq!(
            VoxelShape::try_from_box([0.75, 0.0, 0.0, 0.25, 1.0, 1.0]).unwrap_err(),
            VoxelShapeError::InvertedBounds
        );
        // Zero-width or thin boxes simplify cleanly to empty.
        assert!(
            VoxelShape::try_from_box([0.5, 0.0, 0.0, 0.5, 1.0, 1.0])
                .unwrap()
                .is_empty()
        );
        assert!(
            VoxelShape::try_from_box([0.0, 0.0, 0.0, 1e-8, 1.0, 1.0])
                .unwrap()
                .is_empty()
        );
        assert!(VoxelShape::try_from_boxes(&[]).unwrap().is_empty());
        assert_eq!(
            VoxelShape::try_from_boxes(&[
                [0.0, 0.0, 0.0, 1.0, 0.5, 1.0],
                [0.5, 0.5, 0.0, 1.0, 1.0, 1.0],
            ])
            .unwrap()
            .boxes()
            .len(),
            2
        );
    }
}
