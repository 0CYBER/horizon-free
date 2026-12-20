use crate::geometry::Axis;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DensityError {
    NonpositiveDimensions,
    NonpositiveSteps,
    VolumeTooLarge,
    BufferTooShort,
}
impl std::fmt::Display for DensityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NonpositiveDimensions => "density dimensions must be positive",
            Self::NonpositiveSteps => "density coordinate steps must be positive",
            Self::VolumeTooLarge => "density volume exceeds the Java array index domain",
            Self::BufferTooShort => "density buffer is smaller than its volume",
        })
    }
}
impl std::error::Error for DensityError {}

/// A bounded strided density volume. The flat layout is X, Z, Y (Y innermost),
/// matching vanilla 26.4's `DensityVolume.indexUnchecked` (`y + (z + x * sizeZ) * sizeY`).
/// Block coordinate multiplication and addition retain Java's i32 wrapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DensityVolume {
    sizes: [usize; 3],
    minimum: [i32; 3],
    steps: [i32; 3],
    size: usize,
}
impl DensityVolume {
    pub fn new(sizes: [i32; 3], minimum: [i32; 3], steps: [i32; 3]) -> Result<Self, DensityError> {
        if sizes.iter().any(|v| *v <= 0) {
            return Err(DensityError::NonpositiveDimensions);
        }
        if steps.iter().any(|v| *v <= 0) {
            return Err(DensityError::NonpositiveSteps);
        }
        let sizes = sizes.map(|v| v as usize);
        let size = sizes
            .into_iter()
            .try_fold(1_usize, |n, v| n.checked_mul(v))
            .filter(|n| *n <= i32::MAX as usize)
            .ok_or(DensityError::VolumeTooLarge)?;
        Ok(Self {
            sizes,
            minimum,
            steps,
            size,
        })
    }
    #[inline]
    pub fn sizes(self) -> [usize; 3] {
        self.sizes
    }
    #[inline]
    pub fn minimum(self) -> [i32; 3] {
        self.minimum
    }
    #[inline]
    pub fn steps(self) -> [i32; 3] {
        self.steps
    }
    #[inline]
    pub fn size(self) -> usize {
        self.size
    }
    /// Vanilla 26.4 `DensityVolume.maxBlock*`: the last sample's block
    /// coordinate, `block(size - 1)` per axis (26.3 returned the extent end,
    /// `min + size * step - 1`).
    #[inline]
    pub fn maximum(self) -> [i32; 3] {
        [
            self.coordinate(0, self.sizes[0] - 1),
            self.coordinate(1, self.sizes[1] - 1),
            self.coordinate(2, self.sizes[2] - 1),
        ]
    }
    #[inline]
    pub fn index(self, position: [usize; 3]) -> Option<usize> {
        let [size_x, size_y, size_z] = self.sizes;
        if position[0] >= size_x || position[1] >= size_y || position[2] >= size_z {
            return None;
        }
        Some(position[1] + (position[2] + position[0] * size_z) * size_y)
    }
    #[inline]
    pub fn block(self, axis: Axis, index: usize) -> Option<i32> {
        let (size, minimum, step) = match axis {
            Axis::X => (self.sizes[0], self.minimum[0], self.steps[0]),
            Axis::Y => (self.sizes[1], self.minimum[1], self.steps[1]),
            Axis::Z => (self.sizes[2], self.minimum[2], self.steps[2]),
        };
        (index < size).then(|| minimum.wrapping_add((index as i32).wrapping_mul(step)))
    }
    /// Find an exact lattice sample, retaining Java's wrapped subtraction and
    /// extent multiplication. Coordinates between samples are cache misses.
    #[inline]
    pub fn index_of_block(self, position: [i32; 3]) -> Option<usize> {
        // `steps` are positive by construction (`new` rejects non-positive
        // steps), so for an in-extent `value` the exact-lattice check
        // `value % step == 0` is the quotient check below, and the quotient
        // is the lattice index: one division per axis instead of two.
        #[inline]
        fn quotient(minimum: i32, step: i32, size: usize, position: i32) -> Option<usize> {
            let value = position.wrapping_sub(minimum);
            let extent = (size as i32).wrapping_mul(step);
            if value < 0 || value >= extent {
                return None;
            }
            let quotient = value / step;
            (quotient.wrapping_mul(step) == value).then_some(quotient as usize)
        }
        let x = quotient(self.minimum[0], self.steps[0], self.sizes[0], position[0])?;
        let y = quotient(self.minimum[1], self.steps[1], self.sizes[1], position[1])?;
        let z = quotient(self.minimum[2], self.steps[2], self.sizes[2], position[2])?;
        (x < self.sizes[0] && y < self.sizes[1] && z < self.sizes[2])
            .then(|| y + (z + x * self.sizes[2]) * self.sizes[1])
    }
    #[inline]
    pub(crate) fn coordinate(self, axis: usize, index: usize) -> i32 {
        self.minimum[axis].wrapping_add((index as i32).wrapping_mul(self.steps[axis]))
    }
}
