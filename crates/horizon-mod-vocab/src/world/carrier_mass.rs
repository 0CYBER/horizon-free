//! Inputs and results for a read-only mass preview of a moving structure.

use crate::BlockKey;

/// A sparse set of world cells and the mass of one cell of each block type,
/// reusable across calls to [`crate::LevelRef::carrier_mass`]. Each call reads
/// the current blocks. A selection holds no chunks or block state snapshots.
// no wire: the custom decoder checks both list lengths before allocating each list.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct CarrierSelection {
    pub(crate) positions: Vec<[i32; 3]>,
    pub(crate) masses: Vec<(BlockKey, f32)>,
}

impl CarrierSelection {
    /// Maximum number of positions and, separately, block masses.
    pub const MAX_CELLS: usize = 4096;

    /// Select distinct cells at world block coordinates. Give each block type
    /// a single finite positive mass in kilograms. Extra mass entries are fine.
    /// A missing mass at the time of the read refuses the whole preview.
    pub fn new(
        mut positions: Vec<[i32; 3]>,
        mut masses: Vec<(BlockKey, f32)>,
    ) -> Result<Self, CarrierMassError> {
        if positions.is_empty() {
            return Err(CarrierMassError::Empty);
        }
        if positions.len() > Self::MAX_CELLS || masses.len() > Self::MAX_CELLS {
            return Err(CarrierMassError::BudgetExceeded);
        }
        positions.sort_unstable();
        if positions.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(CarrierMassError::DuplicateCell);
        }
        masses.sort_unstable_by_key(|(block, _)| block.0);
        if masses.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(CarrierMassError::DuplicateBlock);
        }
        for &(block, mass) in &masses {
            if !mass.is_finite() || mass <= 0.0 {
                return Err(CarrierMassError::InvalidMass(block));
            }
        }
        Ok(Self { positions, masses })
    }

    /// Selected world positions ordered by X, then Y, then Z.
    pub fn positions(&self) -> &[[i32; 3]] {
        &self.positions
    }

    /// Kilograms per cell of this block type, if supplied.
    pub fn mass_for(&self, block: BlockKey) -> Option<f32> {
        let slot = self
            .masses
            .binary_search_by_key(&block.0, |(key, _)| key.0)
            .ok()?;
        Some(self.masses[slot].1)
    }
}

/// Mass properties of the selected blocks before assembly, in local axes
/// parallel to the world's X, Y and Z axes.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct CarrierMass {
    /// World block corner at the minimum of each selected axis.
    pub origin: [i32; 3],
    /// Total mass in kilograms.
    pub mass: f64,
    /// Center of mass in blocks relative to `origin`.
    pub center: [f64; 3],
    /// Inertia tensor about `center`, row-major in kg·block², including
    /// each uniform unit cube's own moment of inertia.
    pub inertia: [[f64; 3]; 3],
}

impl CarrierMass {
    /// Build a mass snapshot from the origin, total mass, local center and tensor.
    pub fn new(origin: [i32; 3], mass: f64, center: [f64; 3], inertia: [[f64; 3]; 3]) -> Self {
        Self {
            origin,
            mass,
            center,
            inertia,
        }
    }
}

/// Why a selection or its mass preview was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum CarrierMassError {
    /// No server level is available for this handle or phase.
    Unavailable,
    /// No cells were selected.
    Empty,
    /// More than 4,096 positions or masses, or more than 64 selected chunks.
    BudgetExceeded,
    /// The same cell occurs twice.
    DuplicateCell,
    /// More than one mass was supplied for a block type.
    DuplicateBlock,
    /// The mass for this block was nonpositive or nonfinite.
    InvalidMass(BlockKey),
    /// An offset from the minimum corner exceeds 127 blocks.
    LocalRange,
    /// This position is outside the world's coordinates or build height.
    OutsideWorld([i32; 3]),
    /// The server does not hold this cell's chunk.
    NotLoaded([i32; 3]),
    /// The selected cell is air.
    Air([i32; 3]),
    /// A selected block type lacks a mass entry.
    MissingMass(BlockKey),
}

impl crate::NoBackend for CarrierMassError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl crate::AccessRefusal for CarrierMassError {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::{BlockKey, CarrierMassError as Error, CarrierSelection as Selection};
    use crate::wire::{Reader, WireError, Writer};

    #[test]
    fn an_ambiguous_or_nonphysical_selection_refuses() {
        let block = BlockKey(0);
        let pos = [1, 2, 3];
        assert_eq!(Selection::new(vec![], vec![]), Err(Error::Empty));
        assert_eq!(
            Selection::new(vec![pos, pos], vec![]),
            Err(Error::DuplicateCell)
        );
        assert_eq!(
            Selection::new(vec![pos], vec![(block, 1.0), (block, 2.0)]),
            Err(Error::DuplicateBlock)
        );
        for mass in [-1.0, 0.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                Selection::new(vec![pos], vec![(block, mass)]),
                Err(Error::InvalidMass(block))
            );
        }
    }

    #[test]
    fn oversized_lists_refuse_at_the_native_and_wire_boundaries() {
        for (positions, masses) in [
            (vec![[0, 0, 0]; 4097], Vec::new()),
            (vec![[0, 0, 0]], vec![(BlockKey(0), 1.0); 4097]),
        ] {
            let mut out = Writer::new();
            out.put(&positions);
            out.put(&masses);
            assert_eq!(
                Reader::decode::<Selection>(out.bytes()),
                Err(WireError::Length)
            );
            assert_eq!(
                Selection::new(positions, masses),
                Err(Error::BudgetExceeded)
            );
        }
    }
}
