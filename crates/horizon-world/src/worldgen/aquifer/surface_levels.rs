//! What a generator's aquifers share between chunks: each asks for preliminary surface levels well
//! outside its own chunk and for the fluid of cells its eight neighbours ask for too. Both depend
//! on the generator and the place alone (for a chunk that neither blends nor carries world
//! fields), so whichever chunk computed them, they are the same.

use super::FluidStatus;
use crate::registry::BlockStateId;
use std::sync::atomic::{AtomicU64, Ordering};

/// Each table is direct-mapped: an entry overwrites whatever last shared its slot. One word holds
/// the key and the value, so it needs no ordering.
const BITS: u32 = 16;
/// The bits of a fluid cell's grid position: 22 for X and Z each and 9 for Y.
const CELL_BITS: u32 = 53;
const STATE_BITS: u32 = 64 - 16 - (CELL_BITS - BITS);

pub struct SurfaceLevels {
    surfaces: Box<[AtomicU64]>,
    fluids: Box<[AtomicU64]>,
}

impl std::fmt::Debug for SurfaceLevels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SurfaceLevels")
    }
}

impl Default for SurfaceLevels {
    fn default() -> Self {
        let table = || (0..1 << BITS).map(|_| AtomicU64::new(0)).collect();
        Self {
            surfaces: table(),
            fluids: table(),
        }
    }
}

/// `value` in `bits` bits, or nothing when it needs more.
fn packed(value: i32, bits: u32) -> Option<u64> {
    let half = 1 << (bits - 1);
    (-half..half)
        .contains(&value)
        .then(|| u64::from(value as u32) & ((1 << bits) - 1))
}

/// The quarter column in 48 bits, or nothing past them (beyond the world border).
fn column(qx: i32, qz: i32) -> Option<u64> {
    Some(packed(qx, 24)? << 24 | packed(qz, 24)?)
}

fn slot(column: u64) -> usize {
    (column.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - BITS)) as usize
}

/// The slot of a fluid cell and what tells it from the slot's other cells: an odd factor only
/// shuffles the positions, so no two share both.
fn cell([x, y, z]: [i32; 3]) -> Option<(usize, u64)> {
    let position = packed(x, 22)? << 31 | packed(z, 22)? << 9 | packed(y, 9)?;
    let mixed = position.wrapping_mul(0x9e37_79b9_7f4a_7c15) & ((1 << CELL_BITS) - 1);
    let rest = CELL_BITS - BITS;
    Some(((mixed >> rest) as usize, mixed & ((1 << rest) - 1)))
}

/// A level in 16 bits, never 0: that marks an empty slot, so `i16::MIN` is not kept.
fn stored(level: i32) -> Option<u64> {
    let stored = i16::try_from(level).ok()? as u16 ^ 0x8000;
    (stored != 0).then_some(u64::from(stored))
}

fn level(entry: u64) -> Option<i32> {
    (entry & 0xffff != 0).then(|| i32::from((entry as u16 ^ 0x8000) as i16))
}

impl SurfaceLevels {
    pub fn get(&self, qx: i32, qz: i32) -> Option<i32> {
        let column = column(qx, qz)?;
        let entry = self.surfaces[slot(column)].load(Ordering::Relaxed);
        level(entry).filter(|_| entry >> 16 == column)
    }

    pub fn insert(&self, qx: i32, qz: i32, level: i32) {
        if let (Some(column), Some(level)) = (column(qx, qz), stored(level)) {
            self.surfaces[slot(column)].store(column << 16 | level, Ordering::Relaxed);
        }
    }

    /// The fluid of the cell at `grid`, if a chunk left it here.
    pub fn fluid(&self, grid: [i32; 3]) -> Option<FluidStatus> {
        let (slot, tag) = cell(grid)?;
        let entry = self.fluids[slot].load(Ordering::Relaxed);
        let level = level(entry).filter(|_| entry >> (16 + STATE_BITS) == tag)?;
        let state = BlockStateId((entry >> 16) as u32 & ((1 << STATE_BITS) - 1));
        Some(FluidStatus { level, state })
    }

    /// Air, water and lava have low ids. Another state may not fit, and is not kept.
    pub fn insert_fluid(&self, grid: [i32; 3], fluid: FluidStatus) {
        let state = u64::from(fluid.state.0);
        if let (Some((slot, tag)), Some(level)) = (cell(grid), stored(fluid.level))
            && state < 1 << STATE_BITS
        {
            let entry = (tag << STATE_BITS | state) << 16 | level;
            self.fluids[slot].store(entry, Ordering::Relaxed);
        }
    }

    pub fn clear(&self) {
        for slot in self.surfaces.iter().chain(&self.fluids) {
            slot.store(0, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_only_the_level_stored_for_that_column() {
        let levels = SurfaceLevels::default();
        for (qx, qz, level) in [(0, 0, 0), (-1, 7, -32512), (7_500_000, -7_500_000, 320)] {
            assert_eq!(levels.get(qx, qz), None);
            levels.insert(qx, qz, level);
            assert_eq!(levels.get(qx, qz), Some(level));
            assert_eq!(levels.get(qz.wrapping_add(1), qx), None);
        }
        levels.insert(1 << 23, 0, 64);
        levels.insert(3, 3, i32::from(i16::MIN));
        levels.insert(4, 4, 70_000);
        assert_eq!(levels.get(1 << 23, 0), None);
        assert_eq!(levels.get(3, 3), None);
        assert_eq!(levels.get(4, 4), None);
        levels.clear();
        assert_eq!(levels.get(0, 0), None);
    }

    #[test]
    fn returns_only_the_fluid_stored_for_that_cell() {
        let levels = SurfaceLevels::default();
        let fluid = |level, state| FluidStatus {
            level,
            state: BlockStateId(state),
        };
        let cells = [
            ([0, 0, 0], fluid(63, 86)),
            ([-1, -7, 1_874_999], fluid(-32512, 0)),
            ([-1_875_000, 255, -3], fluid(-54, 2047)),
        ];
        for (grid, status) in cells {
            assert_eq!(levels.fluid(grid), None);
            levels.insert_fluid(grid, status);
            assert_eq!(levels.fluid(grid), Some(status));
            assert_eq!(levels.fluid([grid[0], grid[1] - 1, grid[2]]), None);
        }
        levels.insert_fluid([5, 0, 5], fluid(63, 2048));
        levels.insert_fluid([6, 256, 5], fluid(63, 86));
        levels.insert_fluid([1 << 21, 0, 5], fluid(63, 86));
        for grid in [[5, 0, 5], [6, 256, 5], [6, -256, 5], [1 << 21, 0, 5]] {
            assert_eq!(levels.fluid(grid), None);
        }
        levels.clear();
        assert_eq!(levels.fluid([0, 0, 0]), None);
    }
}
