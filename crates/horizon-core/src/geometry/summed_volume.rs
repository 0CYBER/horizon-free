//! A summed-volume table over a box of cells: how many cells of any sub-box are marked, in eight lookups.
//!
//! Built once from a predicate over the cells (`SummedVolume::build`), then asked about sub-boxes
//! (`SummedVolume::count`). A blast asks whether the cells a ray can visit hold a block that may collide.

/// Counts of marked cells, summed over the boxes from the origin, for a box of `n` cells.
#[derive(Clone, Debug, Default)]
pub struct SummedVolume {
    n: [usize; 3],
    sums: Vec<u32>,
}

impl SummedVolume {
    fn at(&self, x: usize, y: usize, z: usize) -> usize {
        (x * (self.n[1] + 1) + y) * (self.n[2] + 1) + z
    }
    /// The cells along each axis.
    pub fn dims(&self) -> [usize; 3] {
        self.n
    }
    /// Fill the table for a box of `n` cells (each axis below `u32::MAX` cells in all), `marked(x, y, z)` saying
    /// whether a cell counts. The cells are asked x, then z, then y fastest: a caller reading a column store can
    /// keep the column of the last cell. The storage is reused.
    pub fn build(&mut self, n: [usize; 3], mut marked: impl FnMut(usize, usize, usize) -> bool) {
        self.n = n;
        self.sums.clear();
        self.sums.resize((n[0] + 1) * (n[1] + 1) * (n[2] + 1), 0);
        // Each sum needs only sums of a lower x, or the same x and a lower z, or the same x and z and a lower y.
        for x in 0..n[0] {
            for z in 0..n[2] {
                for y in 0..n[1] {
                    let v = u32::from(marked(x, y, z))
                        + self.sums[self.at(x, y + 1, z + 1)]
                        + self.sums[self.at(x + 1, y, z + 1)]
                        + self.sums[self.at(x + 1, y + 1, z)]
                        - self.sums[self.at(x, y, z + 1)]
                        - self.sums[self.at(x, y + 1, z)]
                        - self.sums[self.at(x + 1, y, z)]
                        + self.sums[self.at(x, y, z)];
                    let i = self.at(x + 1, y + 1, z + 1);
                    self.sums[i] = v;
                }
            }
        }
    }
    /// The marked cells of the box `lo..hi` (half open, cell indices), or None when it reaches past the table.
    /// An empty box counts 0.
    pub fn count(&self, lo: [usize; 3], hi: [usize; 3]) -> Option<u32> {
        if (0..3).any(|k| hi[k] > self.n[k]) {
            return None;
        }
        if (0..3).any(|k| lo[k] >= hi[k]) {
            return Some(0);
        }
        let s = |x, y, z| i64::from(self.sums[self.at(x, y, z)]);
        let (a, b) = (lo, hi);
        let total =
            s(b[0], b[1], b[2]) - s(a[0], b[1], b[2]) - s(b[0], a[1], b[2]) - s(b[0], b[1], a[2])
                + s(a[0], a[1], b[2])
                + s(a[0], b[1], a[2])
                + s(b[0], a[1], a[2])
                - s(a[0], a[1], a[2]);
        u32::try_from(total).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xorshift(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// Every sub-box counts what a walk over its cells counts, for sparse and dense marks and odd dimensions.
    #[test]
    fn a_box_counts_what_its_cells_hold() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut table = SummedVolume::default();
        for (n, density) in [
            ([7, 5, 9], 2),
            ([25, 25, 25], 9),
            ([3, 11, 2], 1),
            ([1, 1, 1], 1),
        ] {
            let cells: Vec<bool> = (0..n[0] * n[1] * n[2])
                .map(|_| xorshift(&mut seed) % 10 < density)
                .collect();
            let marked = |x: usize, y: usize, z: usize| cells[(x * n[1] + y) * n[2] + z];
            table.build(n, marked);
            assert_eq!(table.dims(), n);
            for _ in 0..400 {
                let mut lo = [0; 3];
                let mut hi = [0; 3];
                for k in 0..3 {
                    let (a, b) = (
                        xorshift(&mut seed) as usize % (n[k] + 1),
                        xorshift(&mut seed) as usize % (n[k] + 1),
                    );
                    (lo[k], hi[k]) = (a.min(b), a.max(b));
                }
                let mut want = 0;
                for x in lo[0]..hi[0] {
                    for y in lo[1]..hi[1] {
                        for z in lo[2]..hi[2] {
                            want += u32::from(marked(x, y, z));
                        }
                    }
                }
                assert_eq!(table.count(lo, hi), Some(want), "{n:?} {lo:?}..{hi:?}");
            }
            assert_eq!(table.count([0; 3], [n[0] + 1, n[1], n[2]]), None);
        }
    }

    /// The cells are asked x, then z, then y fastest (a caller keeps the column of the last cell).
    #[test]
    fn cells_are_asked_column_by_column() {
        let mut asked = Vec::new();
        SummedVolume::default().build([2, 2, 2], |x, y, z| {
            asked.push((x, y, z));
            false
        });
        assert_eq!(
            asked,
            [
                (0, 0, 0),
                (0, 1, 0),
                (0, 0, 1),
                (0, 1, 1),
                (1, 0, 0),
                (1, 1, 0),
                (1, 0, 1),
                (1, 1, 1)
            ]
        );
    }
}
