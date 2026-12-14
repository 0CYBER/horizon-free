use super::{ShapeError, VoxelShape, volume};
use crate::geometry::Axis;

/// One of the 48 octahedral symmetries of a unit cube (`OctahedralGroup`),
/// described by which source axis each new axis `[X, Y, Z]` comes from and
/// whether that new axis is flipped about `0.5`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShapeRotation {
    axes: [Axis; 3],
    flips: [bool; 3],
}

impl ShapeRotation {
    /// The identity symmetry (no permutation, no axis flip).
    pub const IDENTITY: Self = Self {
        axes: [Axis::X, Axis::Y, Axis::Z],
        flips: [false; 3],
    };

    /// Constructs a symmetry from the source axis for each new `[X, Y, Z]`
    /// axis and whether each new axis is reversed about `0.5`.
    /// Returns `None` if any source axis is repeated.
    pub const fn try_new(axes: [Axis; 3], flips: [bool; 3]) -> Option<Self> {
        let a = axes[0] as usize;
        let b = axes[1] as usize;
        let c = axes[2] as usize;
        if a == b || a == c || b == c {
            return None;
        }
        Some(Self { axes, flips })
    }

    /// The source axis mapped to each new `[X, Y, Z]` axis.
    #[inline]
    pub const fn axes(self) -> [Axis; 3] {
        self.axes
    }

    /// Whether each new `[X, Y, Z]` axis is flipped about `0.5`.
    #[inline]
    pub const fn flips(self) -> [bool; 3] {
        self.flips
    }

    /// Whether this symmetry leaves every axis unpermuted and unflipped.
    #[inline]
    pub const fn is_identity(self) -> bool {
        (self.axes[0] as usize) == 0
            && (self.axes[1] as usize) == 1
            && (self.axes[2] as usize) == 2
            && !self.flips[0]
            && !self.flips[1]
            && !self.flips[2]
    }
}

impl VoxelShape {
    /// `Shapes.rotate` about the block's centre `(0.5, 0.5, 0.5)`.
    ///
    /// Cells move by the axis permutation and its flips; a flipped axis's
    /// coordinates are `-(v - 0.5) + 0.5` read from the top down. Cube shapes
    /// stay cube shapes, array shapes keep their coordinate ranges, identity
    /// returns the same shape (same identity), and an empty shape stays the
    /// shared empty shape.
    pub fn rotated(&self, rotation: ShapeRotation) -> Result<Self, ShapeError> {
        if rotation.is_identity() {
            return Ok(self.clone());
        }
        if self.is_empty() {
            return Ok(Self::empty());
        }
        let old_sizes = self.sizes();
        let axes = rotation.axes();
        let flips = rotation.flips();
        let new_sizes = std::array::from_fn(|i| old_sizes[axes[i] as usize]);
        let count = volume(new_sizes)?;
        let mut occupied = Vec::with_capacity(count);
        for x in 0..new_sizes[0] {
            for y in 0..new_sizes[1] {
                for z in 0..new_sizes[2] {
                    let new_pos = [x, y, z];
                    let mut src_pos = [0i32; 3];
                    for new_axis in 0..3 {
                        let src_axis = axes[new_axis] as usize;
                        let coord = if flips[new_axis] {
                            new_sizes[new_axis] - 1 - new_pos[new_axis]
                        } else {
                            new_pos[new_axis]
                        };
                        src_pos[src_axis] = coord as i32;
                    }
                    occupied.push(self.is_full(src_pos[0], src_pos[1], src_pos[2]));
                }
            }
        }
        if self.is_cube() {
            return Self::from_cube(new_sizes, &occupied);
        }
        let old_coordinate_cubes = self.cube_coordinate_axes();
        let new_coordinate_cubes = std::array::from_fn(|i| old_coordinate_cubes[axes[i] as usize]);
        let new_coords = std::array::from_fn(|i| {
            let src = self.coordinates(axes[i]);
            if new_coordinate_cubes[i] {
                src.to_vec()
            } else if flips[i] {
                src.iter().rev().map(|&v| -(v - 0.5) + 0.5).collect()
            } else {
                src.to_vec()
            }
        });
        Self::build(new_coords, &occupied, false, new_coordinate_cubes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Aabb, ShapeOp, Vec3};

    #[test]
    fn repeated_axis_is_refused() {
        assert!(ShapeRotation::try_new([Axis::X, Axis::X, Axis::Z], [false; 3]).is_none());
        assert!(ShapeRotation::try_new([Axis::X, Axis::Y, Axis::X], [false; 3]).is_none());
        assert!(ShapeRotation::try_new([Axis::Y, Axis::Z, Axis::Z], [false; 3]).is_none());
        assert!(ShapeRotation::IDENTITY.is_identity());
    }

    #[test]
    fn quarter_turn_cube_cell_and_four_turns_return_to_start() {
        // 90 degrees about Y: (x, y, z) -> (1 - z, y, x).
        let rot_y =
            ShapeRotation::try_new([Axis::Z, Axis::Y, Axis::X], [true, false, false]).unwrap();
        let start = VoxelShape::from_box(Aabb::new(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.5, 1.0, 0.25),
        ))
        .unwrap();
        assert!(start.is_cube());

        let once = start.rotated(rot_y).unwrap();
        assert!(once.is_cube());
        assert_eq!(
            once.boxes(),
            &[Aabb::new(
                Vec3::new(0.75, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 0.5)
            )]
        );

        let full_circle = once
            .rotated(rot_y)
            .unwrap()
            .rotated(rot_y)
            .unwrap()
            .rotated(rot_y)
            .unwrap();
        assert!(full_circle.is_cube());
        assert_eq!(full_circle.boxes(), start.boxes());
    }

    #[test]
    fn flipped_axis_reverses_array_coordinates_about_half() {
        let flip_x =
            ShapeRotation::try_new([Axis::X, Axis::Y, Axis::Z], [true, false, false]).unwrap();
        // Coordinates outside 1/8 grid so it stays an array shape.
        let shape = VoxelShape::from_box(Aabb::new(
            Vec3::new(0.1, 0.0, 0.0),
            Vec3::new(0.3, 1.0, 1.0),
        ))
        .unwrap();
        assert!(!shape.is_cube());

        let flipped = shape.rotated(flip_x).unwrap();
        assert!(!flipped.is_cube());
        assert_eq!(
            flipped.coordinates(Axis::X),
            &[-(0.3 - 0.5) + 0.5, -(0.1 - 0.5) + 0.5]
        );
    }

    #[test]
    fn identity_and_empty_preserve_identities() {
        let rot =
            ShapeRotation::try_new([Axis::Z, Axis::Y, Axis::X], [true, false, false]).unwrap();
        let empty = VoxelShape::empty();
        assert!(empty.rotated(rot).unwrap().same_identity(&empty));

        let box_shape = VoxelShape::from_box(Aabb::new(
            Vec3::new(0.1, 0.2, 0.3),
            Vec3::new(0.4, 0.5, 0.6),
        ))
        .unwrap();
        assert!(
            box_shape
                .rotated(ShapeRotation::IDENTITY)
                .unwrap()
                .same_identity(&box_shape)
        );
    }

    #[test]
    fn large_negative_bounds_flip_to_tied_coordinates_and_optimize_cleanly() {
        let flip_x =
            ShapeRotation::try_new([Axis::X, Axis::Y, Axis::Z], [true, false, false]).unwrap();
        let shape = VoxelShape::from_box(Aabb::new(
            Vec3::new(-9007199254740992.0, 0.0, 0.0),
            Vec3::new(-9007199254740991.0, 1.0, 1.0),
        ))
        .unwrap();
        let flipped = shape.rotated(flip_x).unwrap();
        assert_eq!(
            flipped.coordinates(Axis::X),
            &[9007199254740992.0, 9007199254740992.0]
        );
        let opt = flipped.optimized().unwrap();
        assert!(opt.same_identity(&VoxelShape::empty()));
        let joined = flipped.join(&VoxelShape::block(), ShapeOp::OR).unwrap();
        assert_eq!(joined.boxes(), VoxelShape::block().boxes());
    }
}
