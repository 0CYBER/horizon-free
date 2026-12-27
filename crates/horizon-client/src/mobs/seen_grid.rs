//! The tick's mob snapshot indexed by where the boxes are, so a box query
//! (`LivingEntity.pushEntities`) reads the mobs near it instead of every
//! mob, and still meets them in snapshot order.
use crate::fast_hash::FxHashMap;
use horizon_core::geometry::{Aabb, Axis};
use horizon_core::jmath::Floor;

/// Width of a grid column, in blocks. Wide enough that a push query (a mob's
/// own box, plus the widest-box margin) touches one or two columns per axis
/// instead of four hash lookups per axis pair, and a mid-range search stays
/// indexed instead of falling back to a full scan; narrow enough that a
/// column holds only the handful of ticking mobs standing in it.
const CELL: f64 = 8.0;

/// Dense cell value for a column with no entries.
const EMPTY: u32 = u32::MAX;

/// A compact snapshot's column box may span this many cells per entry (and at
/// least 64 cells) before it falls back to the sparse map.
const DENSE_CELLS_PER_ENTRY: usize = 4;

/// Snapshot indices by the column holding each box's minimum corner.
#[derive(Default)]
pub struct SeenGrid {
    /// List index by packed column, for spread-out snapshots.
    sparse: FxHashMap<u64, u32>,
    /// List index by flattened position in the column box, for compact
    /// snapshots; `EMPTY` where a column has no list.
    dense: Vec<u32>,
    dense_origin: (i32, i32),
    dense_dims: (usize, usize),
    /// Dense positions holding a list; only these are cleared between rebuilds.
    dense_touched: Vec<u32>,
    dense_layout: bool,
    lists: Vec<Vec<u32>>,
    active_lists: usize,
    cell_of: Vec<(i32, i32)>,
    /// Each entry's box, side by side: a crowd's box test reads these instead of the whole
    /// snapshot rows they come from.
    box_of: Vec<Aabb>,
    /// The widest box (along x or z) the grid has held: no box reaches
    /// further than this past its minimum corner.
    reach: f64,
    /// The entries a query counts when it decides to scan them all instead (at least the grid's
    /// own): a grid of part of a list answers as the whole list's would.
    entries: usize,
}

fn column(x: f64, z: f64) -> (i32, i32) {
    ((x / CELL).floor_i32(), (z / CELL).floor_i32())
}
fn corner(b: Aabb) -> (i32, i32) {
    column(b.min(Axis::X), b.min(Axis::Z))
}
fn width(b: Aabb) -> f64 {
    (b.max(Axis::X) - b.min(Axis::X)).max(b.max(Axis::Z) - b.min(Axis::Z))
}
fn pack_column(x: i32, z: i32) -> u64 {
    (u64::from(x as u32) << 32) | u64::from(z as u32)
}

impl SeenGrid {
    /// The boxes of the snapshot's entries, in order.
    pub fn new(boxes: impl Iterator<Item = Aabb>) -> Self {
        let mut grid = Self::default();
        grid.rebuild(boxes);
        grid
    }
    /// Rebuild the grid for a new tick's boxes, reusing the cell buffers and per-cell
    /// `Vec<u32>` pool so steady-state ticks make zero heap allocations.
    pub fn rebuild(&mut self, boxes: impl Iterator<Item = Aabb>) {
        self.clear_lookup();
        for list in &mut self.lists[..self.active_lists] {
            list.clear();
        }
        self.active_lists = 0;
        self.cell_of.clear();
        self.box_of.clear();
        self.reach = 0.0;
        self.entries = 0;
        let mut lo = (i32::MAX, i32::MAX);
        let mut hi = (i32::MIN, i32::MIN);
        for b in boxes {
            let at = corner(b);
            self.reach = self.reach.max(width(b));
            self.cell_of.push(at);
            self.box_of.push(b);
            lo = (lo.0.min(at.0), lo.1.min(at.1));
            hi = (hi.0.max(at.0), hi.1.max(at.1));
        }
        let n = self.cell_of.len();
        if n == 0 {
            self.dense_layout = false;
            self.sparse.clear();
            self.dense.clear();
            self.dense_origin = (0, 0);
            self.dense_dims = (0, 0);
            self.dense_touched.clear();
            self.shrink_after_empty();
            return;
        }
        let nx = (i64::from(hi.0) - i64::from(lo.0) + 1) as i128;
        let nz = (i64::from(hi.1) - i64::from(lo.1) + 1) as i128;
        let dense_limit = n.saturating_mul(DENSE_CELLS_PER_ENTRY).max(64) as i128;
        let dense_cells = nx * nz;
        if dense_cells <= dense_limit {
            self.dense_layout = true;
            self.sparse.clear();
            self.dense_origin = lo;
            self.dense_dims = (nx as usize, nz as usize);
            self.dense.resize(dense_cells as usize, EMPTY);
            self.dense_touched.clear();
            for i in 0..n {
                let at = self.cell_of[i];
                let flat = self
                    .dense_flat(at)
                    .expect("corner is inside the rebuilt column box");
                let idx = self.dense[flat];
                let idx = if idx == EMPTY {
                    let new_idx = self.new_list();
                    self.dense[flat] = new_idx;
                    self.dense_touched.push(flat as u32);
                    new_idx
                } else {
                    idx
                };
                self.lists[idx as usize].push(i as u32);
            }
        } else {
            self.dense_layout = false;
            self.sparse.clear();
            self.dense.clear();
            self.dense_origin = (0, 0);
            self.dense_dims = (0, 0);
            self.dense_touched.clear();
            for i in 0..n {
                let at = self.cell_of[i];
                let key = pack_column(at.0, at.1);
                let idx = match self.sparse.get(&key).copied() {
                    Some(idx) => idx,
                    None => {
                        let idx = self.new_list();
                        self.sparse.insert(key, idx);
                        idx
                    }
                };
                self.lists[idx as usize].push(i as u32);
            }
        }
        self.shrink_after_empty();
    }
    fn clear_lookup(&mut self) {
        if self.dense_layout {
            for &flat in &self.dense_touched {
                self.dense[flat as usize] = EMPTY;
            }
            self.dense_touched.clear();
        } else {
            self.sparse.clear();
        }
    }
    fn shrink_after_empty(&mut self) {
        if self.cell_of.is_empty() && self.lists.len() > 2048 {
            self.sparse.shrink_to_fit();
            self.dense.clear();
            self.dense.shrink_to_fit();
            self.dense_touched.clear();
            self.dense_touched.shrink_to_fit();
            self.lists.clear();
            self.lists.shrink_to_fit();
            self.cell_of.shrink_to_fit();
            self.box_of.shrink_to_fit();
        }
    }
    #[inline]
    fn new_list(&mut self) -> u32 {
        let idx = self.active_lists;
        self.active_lists += 1;
        if idx == self.lists.len() {
            self.lists.push(Vec::new());
        }
        idx as u32
    }
    #[inline]
    fn dense_flat(&self, (x, z): (i32, i32)) -> Option<usize> {
        let (ox, oz) = self.dense_origin;
        let dx = i64::from(x) - i64::from(ox);
        let dz = i64::from(z) - i64::from(oz);
        if dx < 0 || dz < 0 {
            return None;
        }
        let (dx, dz) = (dx as usize, dz as usize);
        if dx >= self.dense_dims.0 || dz >= self.dense_dims.1 {
            return None;
        }
        Some(dx * self.dense_dims.1 + dz)
    }
    #[inline]
    fn cell_at(&self, x: i32, z: i32) -> Option<u32> {
        if self.dense_layout {
            let idx = self.dense[self.dense_flat((x, z))?];
            (idx != EMPTY).then_some(idx)
        } else {
            self.sparse.get(&pack_column(x, z)).copied()
        }
    }
    fn ensure_cell(&mut self, at: (i32, i32)) -> u32 {
        if self.dense_layout {
            if let Some(flat) = self.dense_flat(at) {
                let idx = self.dense[flat];
                if idx != EMPTY {
                    return idx;
                }
                let new_idx = self.new_list();
                self.dense[flat] = new_idx;
                self.dense_touched.push(flat as u32);
                return new_idx;
            }
            self.migrate_dense_to_sparse();
        }
        let key = pack_column(at.0, at.1);
        if let Some(&idx) = self.sparse.get(&key) {
            return idx;
        }
        let idx = self.new_list();
        self.sparse.insert(key, idx);
        idx
    }
    fn migrate_dense_to_sparse(&mut self) {
        let (ox, oz) = self.dense_origin;
        let nz = self.dense_dims.1;
        self.sparse.clear();
        for &flat in &self.dense_touched {
            let idx = self.dense[flat as usize];
            if idx == EMPTY {
                continue;
            }
            if self.lists[idx as usize].is_empty() {
                self.dense[flat as usize] = EMPTY;
                continue;
            }
            let flat = flat as usize;
            let x = (i64::from(ox) + (flat / nz) as i64) as i32;
            let z = (i64::from(oz) + (flat % nz) as i64) as i32;
            self.sparse.insert(pack_column(x, z), idx);
            self.dense[flat] = EMPTY;
        }
        self.dense_touched.clear();
        self.dense_layout = false;
        self.dense_origin = (0, 0);
        self.dense_dims = (0, 0);
        self.dense.clear();
    }
    /// The widest box and the entries it has, for a grid of part of its entries that must meet
    /// the same entries in the same order (the server's parallel mob tick).
    pub fn bounds(&self) -> (f64, usize) {
        (self.reach, self.cell_of.len().max(self.entries))
    }
    /// [`Self::bounds`] of the grid of `boxes`, without building it.
    pub fn bounds_of(boxes: impl Iterator<Item = Aabb>) -> (f64, usize) {
        boxes.fold((0.0_f64, 0), |(reach, n), b| (reach.max(width(b)), n + 1))
    }
    /// Answer queries as a grid of `bounds` would: as wide a margin, and a scan past as many
    /// entries.
    pub fn answering_as(mut self, (reach, entries): (f64, usize)) -> Self {
        self.reach = self.reach.max(reach);
        self.entries = entries;
        self
    }
    /// Entry `i`'s box is now `b` (the mob moved or resized).
    pub fn update(&mut self, i: usize, b: Aabb) {
        self.reach = self.reach.max(width(b));
        self.box_of[i] = b;
        let at = corner(b);
        let old = std::mem::replace(&mut self.cell_of[i], at);
        if old == at {
            return;
        }
        if let Some(old_idx) = self.cell_at(old.0, old.1) {
            let list = &mut self.lists[old_idx as usize];
            if let Ok(k) = list.binary_search(&(i as u32)) {
                list.remove(k);
            }
        }
        let new_idx = self.ensure_cell(at);
        let list = &mut self.lists[new_idx as usize];
        let idx = match list.binary_search(&(i as u32)) {
            Ok(k) | Err(k) => k,
        };
        list.insert(idx, i as u32);
    }
    fn query_columns(&self, area: Aabb) -> Option<((i32, i32), (i32, i32))> {
        let margin = self.reach + 1.0;
        let min_x = area.min(Axis::X) - margin;
        let min_z = area.min(Axis::Z) - margin;
        let max_x = area.max(Axis::X);
        let max_z = area.max(Axis::Z);
        if !min_x.is_finite() || !min_z.is_finite() || !max_x.is_finite() || !max_z.is_finite() {
            return None;
        }
        let lo = column(min_x, min_z);
        let hi = column(max_x, max_z);
        let span = |a: i32, b: i32| i64::from(b) - i64::from(a) + 1;
        let (nx, nz) = (span(lo.0, hi.0), span(lo.1, hi.1));
        let max_cells = (self.cell_of.len().max(self.entries) as i64).max(64);
        if nx < 1 || nz < 1 || nx.saturating_mul(nz) > max_cells {
            return None;
        }
        Some((lo, hi))
    }
    /// The columns `candidates(area, ..)` reads, as `((x0, z0), (x1, z1))`; `None` where it gives
    /// up and the caller scans every entry. An entry `i` is among the candidates exactly when
    /// [`Self::in_columns`] holds for it.
    pub fn admission(&self, area: Aabb) -> Option<((i32, i32), (i32, i32))> {
        self.query_columns(area)
    }
    /// Whether entry `i`'s corner column is within the columns [`Self::admission`] gave.
    #[inline]
    pub fn in_columns(&self, i: u32, (lo, hi): ((i32, i32), (i32, i32))) -> bool {
        let c = self.cell_of[i as usize];
        lo.0 <= c.0 && c.0 <= hi.0 && lo.1 <= c.1 && c.1 <= hi.1
    }
    /// Whether any entry passing `hit` sits in columns overlapping `area` (zero allocations).
    pub fn any_in(&self, area: Aabb, entries: usize, mut hit: impl FnMut(u32) -> bool) -> bool {
        let Some((lo, hi)) = self.admission(area) else {
            return (0..entries as u32).any(hit);
        };
        for x in lo.0..=hi.0 {
            for z in lo.1..=hi.1 {
                if let Some(idx) = self.cell_at(x, z)
                    && self.lists[idx as usize].iter().copied().any(&mut hit)
                {
                    return true;
                }
            }
        }
        false
    }
    /// The indices, ascending, of every entry whose box meets `area`: what is left of
    /// [`Self::candidates`] after the box test. False where that gives up.
    pub fn overlapping(&self, area: Aabb, out: &mut Vec<u32>) -> bool {
        out.clear();
        let Some((lo, hi)) = self.query_columns(area) else {
            return false;
        };
        let mut columns = 0;
        for x in lo.0..=hi.0 {
            for z in lo.1..=hi.1 {
                let Some(idx) = self.cell_at(x, z) else {
                    continue;
                };
                let before = out.len();
                out.extend(
                    self.lists[idx as usize]
                        .iter()
                        .filter(|&&i| self.box_of[i as usize].intersects(area)),
                );
                columns += usize::from(out.len() > before);
            }
        }
        // Each column's list is ascending.
        if columns > 1 {
            sort_entries(out, self.cell_of.len());
        }
        true
    }
    /// The indices, ascending, of every entry whose box can meet `area`
    /// (a superset: callers still test it). False when the area spans more
    /// columns than the grid has entries (at least 64), or is not finite:
    /// scan them all.
    pub fn candidates(&self, area: Aabb, out: &mut Vec<u32>) -> bool {
        out.clear();
        // A box meets `area` only if its minimum corner is below area.max
        // and within `reach` (plus a margin for rounding) of area.min.
        let Some((lo, hi)) = self.query_columns(area) else {
            return false;
        };
        let mut slices = [&[][..]; 16];
        let mut num_slices = 0;
        let mut overflow = false;
        for x in lo.0..=hi.0 {
            for z in lo.1..=hi.1 {
                if let Some(idx) = self.cell_at(x, z) {
                    let list = &self.lists[idx as usize];
                    if !list.is_empty() {
                        if num_slices < slices.len() {
                            slices[num_slices] = list.as_slice();
                            num_slices += 1;
                        } else {
                            overflow = true;
                            out.extend_from_slice(list);
                        }
                    }
                }
            }
        }
        if overflow {
            for s in &slices[..num_slices] {
                out.extend_from_slice(s);
            }
            sort_entries(out, self.cell_of.len());
            return true;
        }
        merge_slices(&slices[..num_slices], out);
        true
    }
}

/// Puts `found`, entry indices below `entries` with none twice, in ascending order. A crowd's
/// query finds a good part of all entries: marking each in a bit set and reading the marks back
/// takes one step an entry, where a sort takes several.
fn sort_entries(found: &mut Vec<u32>, entries: usize) {
    thread_local! {
        static MARKS: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    if found.len() < 32 || found.len() < entries / 32 {
        found.sort_unstable();
        return;
    }
    MARKS.with_borrow_mut(|marks| {
        marks.clear();
        marks.resize(entries.div_ceil(64), 0);
        for &i in found.iter() {
            marks[i as usize / 64] |= 1 << (i % 64);
        }
        found.clear();
        for (word, &bits) in marks.iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                found.push(word as u32 * 64 + bits.trailing_zeros());
                bits &= bits - 1;
            }
        }
    });
}

fn merge_2(s0: &[u32], s1: &[u32], out: &mut Vec<u32>) {
    out.reserve(s0.len() + s1.len());
    let (mut i, mut j) = (0, 0);
    while i < s0.len() && j < s1.len() {
        if s0[i] < s1[j] {
            out.push(s0[i]);
            i += 1;
        } else {
            out.push(s1[j]);
            j += 1;
        }
    }
    out.extend_from_slice(&s0[i..]);
    out.extend_from_slice(&s1[j..]);
}

fn merge_slices(slices: &[&[u32]], out: &mut Vec<u32>) {
    match slices.len() {
        0 => {}
        1 => out.extend_from_slice(slices[0]),
        2 => merge_2(slices[0], slices[1], out),
        3 => {
            let (mut i, mut j, mut k) = (0, 0, 0);
            let (s0, s1, s2) = (slices[0], slices[1], slices[2]);
            out.reserve(s0.len() + s1.len() + s2.len());
            while i < s0.len() || j < s1.len() || k < s2.len() {
                let v0 = if i < s0.len() { s0[i] } else { u32::MAX };
                let v1 = if j < s1.len() { s1[j] } else { u32::MAX };
                let v2 = if k < s2.len() { s2[k] } else { u32::MAX };
                if v0 <= v1 && v0 <= v2 {
                    out.push(v0);
                    i += 1;
                } else if v1 <= v2 {
                    out.push(v1);
                    j += 1;
                } else {
                    out.push(v2);
                    k += 1;
                }
            }
        }
        4 => {
            let (mut i, mut j, mut k, mut l) = (0, 0, 0, 0);
            let (s0, s1, s2, s3) = (slices[0], slices[1], slices[2], slices[3]);
            out.reserve(s0.len() + s1.len() + s2.len() + s3.len());
            while i < s0.len() || j < s1.len() || k < s2.len() || l < s3.len() {
                let v0 = if i < s0.len() { s0[i] } else { u32::MAX };
                let v1 = if j < s1.len() { s1[j] } else { u32::MAX };
                let v2 = if k < s2.len() { s2[k] } else { u32::MAX };
                let v3 = if l < s3.len() { s3[l] } else { u32::MAX };
                if v0 <= v1 && v0 <= v2 && v0 <= v3 {
                    out.push(v0);
                    i += 1;
                } else if v1 <= v2 && v1 <= v3 {
                    out.push(v1);
                    j += 1;
                } else if v2 <= v3 {
                    out.push(v2);
                    k += 1;
                } else {
                    out.push(v3);
                    l += 1;
                }
            }
        }
        _ => {
            for s in slices {
                out.extend_from_slice(s);
            }
            out.sort_unstable();
        }
    }
}

impl super::BoxReach {
    /// The box that holds the box of each mob this was worked out for, standing at `at`: an
    /// area clear of it is one [`super::BoxReach::may_meet`] turns away.
    pub fn around(self, at: horizon_core::geometry::Vec3) -> Aabb {
        use horizon_core::geometry::Vec3;
        let (w, b, h) = (self.half_width, self.below, self.height);
        Aabb::new(
            Vec3::new(at.x - w, at.y - b, at.z - w),
            Vec3::new(at.x + w, at.y + h, at.z + w),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;

    fn boxed(x: f64, y: f64, z: f64, w: f64) -> Aabb {
        Aabb::new(Vec3::new(x, y, z), Vec3::new(x + w, y + 1.8, z + w))
    }

    fn assert_answers_match_columns(grid: &SeenGrid, boxes: &[Aabb], area: Aabb) -> bool {
        let mut out = Vec::new();
        let Some(columns) = grid.admission(area) else {
            return false;
        };
        let expected: Vec<u32> = (0..boxes.len() as u32)
            .filter(|&i| grid.in_columns(i, columns))
            .collect();
        assert!(grid.candidates(area, &mut out));
        assert_eq!(out, expected);
        assert_eq!(
            grid.any_in(area, boxes.len(), |i| boxes[i as usize].intersects(area)),
            out.iter().any(|&i| boxes[i as usize].intersects(area))
        );
        true
    }

    #[test]
    fn candidates_hold_every_meeting_box_in_order() {
        // A small LCG keeps the test free of dependencies.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let mut boxes: Vec<Aabb> = (0..300)
            .map(|_| {
                boxed(
                    next(64.0) - 32.0,
                    next(8.0),
                    next(64.0) - 32.0,
                    0.3 + next(1.2),
                )
            })
            .collect();
        let mut grid = SeenGrid::new(boxes.iter().copied());
        let mut out = Vec::new();
        let mut indexed = 0;
        for round in 0..2000 {
            // Move one box, sometimes far and wider, as mobs do between queries.
            let i = round % boxes.len();
            let w = if round % 97 == 0 { 3.9 } else { 0.6 };
            boxes[i] = boxed(next(80.0) - 40.0, next(8.0), next(80.0) - 40.0, w);
            grid.update(i, boxes[i]);
            let area = boxed(next(70.0) - 35.0, next(8.0), next(70.0) - 35.0, next(2.0));
            let expected: Vec<u32> = (0..boxes.len() as u32)
                .filter(|&j| boxes[j as usize].intersects(area))
                .collect();
            if grid.candidates(area, &mut out) {
                indexed += 1;
                assert!(out.windows(2).all(|p| p[0] < p[1]), "ascending, no repeats");
                let met: Vec<u32> = out
                    .iter()
                    .copied()
                    .filter(|&j| boxes[j as usize].intersects(area))
                    .collect();
                assert_eq!(met, expected);
                assert!(grid.overlapping(area, &mut out));
                assert_eq!(out, expected);
            }
        }
        assert!(indexed > 1900, "the grid answered {indexed} of 2000");
    }

    #[test]
    fn unbounded_areas_fall_back_to_a_full_scan() {
        let grid = SeenGrid::new([boxed(0.0, 0.0, 0.0, 0.6)].into_iter());
        let mut out = Vec::new();
        let huge = Aabb::new(
            Vec3::new(f64::NEG_INFINITY, 0.0, 0.0),
            Vec3::new(f64::INFINITY, 1.0, 1.0),
        );
        assert!(!grid.candidates(huge, &mut out));
    }

    #[test]
    fn candidates_merges_multiple_cells_in_strict_order() {
        // Place boxes across 4 adjacent grid cells: (0, 0), (8, 0), (0, 8), (8, 8)
        // With interleaving snapshot indices to test 1, 2, 3, and 4-way merges.
        let boxes = vec![
            boxed(0.5, 64.0, 0.5, 0.6), // 0: cell (0, 0)
            boxed(8.5, 64.0, 0.5, 0.6), // 1: cell (1, 0)
            boxed(0.5, 64.0, 8.5, 0.6), // 2: cell (0, 1)
            boxed(8.5, 64.0, 8.5, 0.6), // 3: cell (1, 1)
            boxed(0.8, 64.0, 0.8, 0.6), // 4: cell (0, 0)
            boxed(8.8, 64.0, 0.8, 0.6), // 5: cell (1, 0)
            boxed(0.8, 64.0, 8.8, 0.6), // 6: cell (0, 1)
            boxed(8.8, 64.0, 8.8, 0.6), // 7: cell (1, 1)
        ];
        let grid = SeenGrid::new(boxes.into_iter());
        let mut out = Vec::new();

        // Query covering only cell (0, 0): indices 0, 4
        let q1 = boxed(0.1, 64.0, 0.1, 1.5);
        assert!(grid.candidates(q1, &mut out));
        assert_eq!(out, vec![0, 4]);

        // Query covering cells (0, 0) and (1, 0): indices 0, 1, 4, 5
        let q2 = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(10.0, 66.0, 1.5));
        assert!(grid.candidates(q2, &mut out));
        assert_eq!(out, vec![0, 1, 4, 5]);

        // Query covering all 4 cells: indices 0..8 in order
        let q4 = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(10.0, 66.0, 10.0));
        assert!(grid.candidates(q4, &mut out));
        assert_eq!(out, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    #[ignore]
    fn bench_dense_farm() {
        let n = 300;
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        // 300 mobs in a 1.5 x 1.5 block pen around (7.5, 64.0, 7.5) crossing cell boundary at 8.0
        let mut boxes: Vec<Aabb> = (0..n)
            .map(|_| {
                let x = 7.5 + next(1.5);
                let z = 7.5 + next(1.5);
                boxed(x, 64.0, z, 0.6)
            })
            .collect();
        let mut grid = SeenGrid::new(boxes.iter().copied());
        let mut out = Vec::new();

        let t = std::time::Instant::now();
        let rounds = 100;
        let mut fallback_count = 0;
        let mut query_dur = std::time::Duration::ZERO;
        let mut update_dur = std::time::Duration::ZERO;
        for _ in 0..rounds {
            for i in 0..n {
                let area = boxes[i];
                let t0 = std::time::Instant::now();
                if !grid.candidates(area, &mut out) {
                    fallback_count += 1;
                    out.clear();
                    out.extend(0..n as u32);
                }
                query_dur += t0.elapsed();
                // small jitter
                let x = 7.5 + next(1.5);
                let z = 7.5 + next(1.5);
                boxes[i] = boxed(x, 64.0, z, 0.6);
                let t1 = std::time::Instant::now();
                grid.update(i, boxes[i]);
                update_dur += t1.elapsed();
            }
        }
        let elapsed = t.elapsed();
        println!(
            "{rounds} ticks of {n} mobs in 1.5x1.5 pen: {elapsed:?} (query: {:.3} ms, update: {:.3} ms, per tick: {:.3} ms, fallback: {fallback_count}/{})",
            query_dur.as_secs_f64() * 1e3 / rounds as f64,
            update_dur.as_secs_f64() * 1e3 / rounds as f64,
            elapsed.as_secs_f64() * 1e3 / rounds as f64,
            rounds * n
        );
    }

    /// A grid of part of a list's boxes that answers as the whole list's grid decides when to scan
    /// every entry and when to look in columns: the part meets its boxes as the whole would.
    #[test]
    fn a_part_answers_as_the_whole_list() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let boxes: Vec<Aabb> = (0..400)
            .map(|_| boxed(next(400.0) - 200.0, next(8.0), next(400.0) - 200.0, 0.6))
            .collect();
        let whole = SeenGrid::new(boxes.iter().copied());
        assert_eq!(SeenGrid::bounds_of(boxes.iter().copied()), whole.bounds());
        let part: Vec<usize> = (0..boxes.len()).step_by(4).collect();
        let grid = SeenGrid::new(part.iter().map(|&i| boxes[i])).answering_as(whole.bounds());
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut scanned = 0;
        for _ in 0..500 {
            let side = next(700.0);
            let area = boxed(next(400.0) - 200.0, next(8.0), next(400.0) - 200.0, side);
            let indexed = whole.candidates(area, &mut a);
            assert_eq!(grid.candidates(area, &mut b), indexed, "{side} blocks");
            scanned += usize::from(!indexed);
            if indexed {
                let met = |out: &[u32]| -> Vec<usize> {
                    out.iter()
                        .map(|&j| part[j as usize])
                        .filter(|&i| boxes[i].intersects(area))
                        .collect()
                };
                let expected: Vec<usize> = a
                    .iter()
                    .map(|&j| j as usize)
                    .filter(|i| i % 4 == 0 && boxes[*i].intersects(area))
                    .collect();
                assert_eq!(met(&b), expected);
            }
        }
        assert!(scanned > 0 && scanned < 500, "{scanned} of 500 scanned");
    }

    #[test]
    fn dense_and_sparse_layouts_answer_with_the_same_candidates() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        for (spread, count, expect_dense) in [(60.0_f64, 300u32, true), (400.0, 400, false)] {
            let boxes: Vec<Aabb> = (0..count)
                .map(|_| boxed(next(spread), 64.0, next(spread), 0.6))
                .collect();
            let grid = SeenGrid::new(boxes.iter().copied());
            assert_eq!(grid.dense_layout, expect_dense, "spread {spread}");
            let mut indexed = 0;
            for _ in 0..300 {
                let side = next(spread * 0.1) + 0.5;
                let x = next(spread * 1.5) - spread * 0.25;
                let z = next(spread * 1.5) - spread * 0.25;
                let area = Aabb::new(Vec3::new(x, 60.0, z), Vec3::new(x + side, 70.0, z + side));
                if assert_answers_match_columns(&grid, &boxes, area) {
                    indexed += 1;
                }
            }
            assert!(
                indexed > 50,
                "{indexed} indexed queries for spread {spread}"
            );
        }
    }

    #[test]
    fn moving_an_entry_out_of_a_dense_box_keeps_answers_exact() {
        let mut boxes: Vec<Aabb> = (0..24)
            .map(|i| boxed((i % 6) as f64 * 2.5, 64.0, (i / 6) as f64 * 2.5, 0.6))
            .collect();
        let mut grid = SeenGrid::new(boxes.iter().copied());
        assert!(grid.dense_layout);
        for area in [
            boxed(2.0, 60.0, 2.0, 4.0),
            boxed(118.0, 60.0, 88.0, 4.0),
            boxed(-5.0, 60.0, -5.0, 8.0),
        ] {
            assert_answers_match_columns(&grid, &boxes, area);
        }

        // A move within the dense column box stays dense and exact.
        boxes[0] = boxed(4.0, 64.0, 0.0, 0.6);
        grid.update(0, boxes[0]);
        assert!(grid.dense_layout);
        assert_answers_match_columns(&grid, &boxes, boxed(2.0, 60.0, 2.0, 4.0));

        // A move outside the dense column box switches to the sparse layout.
        boxes[5] = boxed(120.0, 64.0, 90.0, 0.6);
        grid.update(5, boxes[5]);
        assert!(!grid.dense_layout);
        let far = boxed(118.0, 64.0, 88.0, 4.0);
        assert_answers_match_columns(&grid, &boxes, far);
        let mut near = Vec::new();
        assert!(grid.candidates(far, &mut near));
        assert!(near.contains(&5));

        // Moving back inside keeps answering exactly, and rebuilding compact boxes becomes dense.
        boxes[5] = boxed(1.0, 64.0, 1.0, 0.6);
        grid.update(5, boxes[5]);
        assert!(!grid.dense_layout);
        assert_answers_match_columns(&grid, &boxes, boxed(2.0, 60.0, 2.0, 4.0));
        grid.rebuild(boxes.iter().copied());
        assert!(grid.dense_layout);
        assert_answers_match_columns(&grid, &boxes, boxed(2.0, 60.0, 2.0, 4.0));
    }

    #[test]
    fn rebuild_steady_state_reuses_pool_and_matches_fresh_grid() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let boxes: Vec<Aabb> = (0..400)
            .map(|_| boxed(next(40.0) - 20.0, 64.0, next(40.0) - 20.0, 0.6))
            .collect();
        let mut grid = SeenGrid::default();
        grid.rebuild(boxes.iter().copied());
        assert!(grid.dense_layout, "compact snapshot uses dense cells");
        let dense_cap = grid.dense.capacity();
        let dense_ptr = grid.dense.as_ptr();
        let touched_ptr = grid.dense_touched.as_ptr();
        let lists_len = grid.lists.len();
        let lists_ptr = grid.lists.as_ptr();
        let cell_of_ptr = grid.cell_of.as_ptr();

        let fresh = SeenGrid::new(boxes.iter().copied());
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..10 {
            grid.rebuild(boxes.iter().copied());
            assert_eq!(grid.dense.capacity(), dense_cap);
            assert_eq!(grid.dense.as_ptr(), dense_ptr);
            assert_eq!(grid.dense_touched.as_ptr(), touched_ptr);
            assert_eq!(grid.lists.len(), lists_len);
            assert_eq!(grid.lists.as_ptr(), lists_ptr);
            assert_eq!(grid.cell_of.as_ptr(), cell_of_ptr);
            let area = boxed(next(30.0) - 15.0, 64.0, next(30.0) - 15.0, 6.0);
            assert_eq!(
                grid.candidates(area, &mut a),
                fresh.candidates(area, &mut b)
            );
            assert_eq!(a, b);
        }
    }
}
