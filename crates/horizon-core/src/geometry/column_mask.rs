//! Marked cells of a box as one bit mask per column, filled as columns are first asked about.
//!
//! Asked whether a sub-box holds a marked cell (`ColumnMask::any`). A blast asks whether the cells a ray can
//! visit hold a block that may collide, and most of its box is never asked about.

/// The bit saying a column was filled; the bits below it are the column's cells.
const FILLED: u32 = 1 << 31;

/// A bit per cell of a box of `n` cells, one word per x, z column.
#[derive(Clone, Debug, Default)]
pub struct ColumnMask {
    n: [usize; 3],
    columns: Vec<u32>,
}

impl ColumnMask {
    /// Forget every column and take a box of `n` cells, at most 31 high. The storage is reused.
    pub fn reset(&mut self, n: [usize; 3]) {
        assert!(n[1] < 32);
        self.n = n;
        self.columns.clear();
        self.columns.resize(n[0] * n[2], 0);
    }
    /// The cells along each axis.
    pub fn dims(&self) -> [usize; 3] {
        self.n
    }
    /// Whether one cell is marked, or None when it is outside the table. `column` as in [`Self::any`].
    #[inline]
    pub fn marked(&mut self, [x, y, z]: [usize; 3], column: impl FnOnce() -> u32) -> Option<bool> {
        if x >= self.n[0] || y >= self.n[1] || z >= self.n[2] {
            return None;
        }
        let marks = &mut self.columns[x * self.n[2] + z];
        if *marks == 0 {
            *marks = column() | FILLED;
        }
        Some(*marks & (1 << y) != 0)
    }
    /// Whether the box `lo..hi` (half open, cell indices) holds a marked cell, or None when it reaches past the
    /// table. `column(x, z)` gives a column's marks, bit y for the cell at height y; it is asked once per column
    /// until the next [`Self::reset`].
    pub fn any(
        &mut self,
        lo: [usize; 3],
        hi: [usize; 3],
        mut column: impl FnMut(usize, usize) -> u32,
    ) -> Option<bool> {
        if (0..3).any(|k| hi[k] > self.n[k]) {
            return None;
        }
        if (0..3).any(|k| lo[k] >= hi[k]) {
            return Some(false);
        }
        let heights = ((1u32 << (hi[1] - lo[1])) - 1) << lo[1];
        for x in lo[0]..hi[0] {
            for z in lo[2]..hi[2] {
                let marks = &mut self.columns[x * self.n[2] + z];
                if *marks == 0 {
                    *marks = column(x, z) | FILLED;
                }
                if *marks & heights != 0 {
                    return Some(true);
                }
            }
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every sub-box answers as a walk over its cells does, asking each column once, for sparse and dense marks
    /// and the tallest column.
    #[test]
    fn a_box_holds_a_mark_when_one_of_its_cells_does() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        let mut table = ColumnMask::default();
        for (n, one_in) in [([7, 5, 9], 40), ([25, 25, 25], 2000), ([3, 31, 2], 3)] {
            let cells: Vec<bool> = (0..n[0] * n[1] * n[2])
                .map(|_| next() % one_in == 0)
                .collect();
            let marked = |x: usize, y: usize, z: usize| cells[(x * n[1] + y) * n[2] + z];
            let mut asked = vec![false; n[0] * n[2]];
            table.reset(n);
            assert_eq!(table.dims(), n);
            for _ in 0..2000 {
                let mut lo = [0; 3];
                let mut hi = [0; 3];
                for k in 0..3 {
                    let (a, b) = (next() % (n[k] + 1), next() % (n[k] + 1));
                    (lo[k], hi[k]) = (a.min(b), a.max(b));
                }
                let want = (lo[0]..hi[0])
                    .any(|x| (lo[1]..hi[1]).any(|y| (lo[2]..hi[2]).any(|z| marked(x, y, z))));
                let got = table.any(lo, hi, |x, z| {
                    assert!(!std::mem::replace(&mut asked[x * n[2] + z], true));
                    (0..n[1]).fold(0, |m, y| m | u32::from(marked(x, y, z)) << y)
                });
                assert_eq!(got, Some(want), "{n:?} {lo:?}..{hi:?}");
                // One cell, one past the box included.
                let [x, y, z]: [usize; 3] = std::array::from_fn(|k| next() % (n[k] + 1));
                let inside = x < n[0] && y < n[1] && z < n[2];
                let got = table.marked([x, y, z], || {
                    assert!(!std::mem::replace(&mut asked[x * n[2] + z], true));
                    (0..n[1]).fold(0, |m, y| m | u32::from(marked(x, y, z)) << y)
                });
                assert_eq!(got, inside.then(|| marked(x, y, z)), "{n:?} {x} {y} {z}");
            }
            assert_eq!(table.any([0; 3], [n[0] + 1, n[1], n[2]], |_, _| 0), None);
        }
    }
}
