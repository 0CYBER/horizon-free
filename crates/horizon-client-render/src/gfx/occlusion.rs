//! `SectionOcclusionGraph`: which sections the camera can see through open
//! faces. Steps lead away from the camera through the faces each section's
//! VisGraph connects, and a section leads on through whatever any of the faces
//! it was entered through connects to, as in vanilla's `runUpdates`.
//!
//! Not vanilla's: beyond 60 blocks vanilla also samples one line from a corner
//! of the section towards the camera every 28 blocks, and hides sections in
//! plain sight when a sample falls in rock (#21432). Here every face keeps the
//! range of directions ([`Span`]) a straight line from around the camera (its
//! [`Eye`]) can cross it in, having come through open sections only, and a step
//! no such line can take is not taken. That never hides a section in sight, and
//! holds until the camera leaves its cell.
//!
//! As in vanilla, the full search runs off the render thread: a worker keeps
//! its own copy of every section's connectivity and searches over dense
//! arrays around the camera. Frames use the last finished graph and never wait
//! for the next one. A section meshed in between propagates into the graph the
//! frame has (vanilla's partial update), so what it opens shows at once; what
//! it closes goes at the next full search.
//!
//! A search due only to sections that closed (terrain arriving: a section not
//! meshed yet connects every face) is spaced out ([`SEARCH_GAP`]); one due to
//! the camera or to anything that opened starts at once. (An unloaded column
//! is not counted as opened: columns leave when the camera changes section.)
//!
//! GPU culling (gfx/gpu_culling.rs) answers as `contains` does from a copy of
//! the graph (`Reach`): the cells it reached, kept as bits too, sent again
//! whenever the generation moves, which it does whenever an answer may change.
use super::SectionKey;
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::mesher::ALL_VISIBLE;
use glam::DVec3;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// Vanilla's `Direction` order: down, up, north, south, west, east.
#[cfg(test)]
const STEPS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];
/// In `Graph::directions`: the cell has a node.
const REACHED: u8 = 1 << 7;
/// Edits kept before a full resend.
const EDIT_CAP: usize = 1 << 16;
/// A search holds for a camera anywhere in the same cell of its section, this
/// many along each axis: fewer cells search less often and cull less.
const CELLS: i32 = 8;
/// How far outside its cell the camera may be, in sections: the eye bobs, the
/// ranges are rounded, and the next search takes a moment to land.
const SLACK: f32 = 1.0 / 16.0;
/// How many blocks outside its cell the camera may be before the graph is
/// dropped instead of used until the next search lands: a teleport, not
/// movement, which would lose its culling at a low frame rate.
const JUMP: f64 = 8.0;

/// The least and the most a search waits after the last one landed when only
/// closed sections are behind it, and between the two [`SEARCH_REST`] times as
/// long as that one took. Until then the graph keeps a few sections more than
/// are seen. Back to back, the searches took most of a core while terrain
/// arrived at view distance 64.
const SEARCH_GAP: (Duration, Duration) = (Duration::from_millis(50), Duration::from_millis(200));
const SEARCH_REST: u32 = 4;
/// Sentinel slab slot index meaning no column is stored.
const EMPTY_SLOT: u32 = u32::MAX;
/// Initial toroidal grid shift (16x16 = 256 cells, 4 KiB).
const MIN_GRID_SHIFT: u8 = 4;
/// Largest toroidal grid kept across `clear` (128x128 = 16,384 cells, 256 KiB;
/// covers render distance 32+ with zero collisions).
const KEEP_GRID_MAX_LEN: usize = 1 << (7 * 2);

#[derive(Clone, Copy)]
struct GridSlot {
    key_packed: u64,
    /// Slab slot index of the cached resident column, or `EMPTY_SLOT`.
    slot: u32,
    /// Number of other resident columns in `Columns::map` hashing to this
    /// toroidal cell. When 0, this cell is authoritative: a miss proves the
    /// column is absent without probing `map`.
    overflow: u32,
}

impl GridSlot {
    const EMPTY: Self = Self {
        key_packed: 0,
        slot: EMPTY_SLOT,
        overflow: 0,
    };
}

#[inline(always)]
fn pack_key(wx: i32, wz: i32) -> u64 {
    u64::from(wx as u32) | (u64::from(wz as u32) << 32)
}

#[inline(always)]
fn grid_index(wx: i32, wz: i32, mask: i32, shift: u8) -> usize {
    (((wz & mask) as usize) << shift) | ((wx & mask) as usize)
}

#[inline]
fn desired_grid_shift(count: usize) -> u8 {
    if count > 8192 {
        8
    } else if count > 2048 {
        7
    } else if count > 512 {
        6
    } else if count > 128 {
        5
    } else {
        MIN_GRID_SHIFT
    }
}

/// Contiguous slab storing per-column section visibility masks (`rows`) and
/// each column's highest non-air section index (`max_non_air`), eliminating
/// one `Box<[u64]>` allocation per loaded column.
struct ColumnSlab {
    /// Sections per column (`sections.max(0) as usize`).
    stride: usize,
    /// Contiguous `[slot * stride + y]` visibility masks.
    rows: Vec<u64>,
    /// Per-slot highest `y` whose visibility mask is not `ALL_VISIBLE`,
    /// saturated at `u8::MAX` when `stride > 256`.
    max_non_air: Vec<u8>,
    /// Recycled slot indices freed when columns become fully open or unload.
    free_slots: Vec<u32>,
}

impl ColumnSlab {
    fn new(sections: i32) -> Self {
        Self {
            stride: sections.max(0) as usize,
            rows: Vec::new(),
            max_non_air: Vec::new(),
            free_slots: Vec::new(),
        }
    }

    fn alloc(&mut self) -> u32 {
        if let Some(slot) = self.free_slots.pop() {
            let base = slot as usize * self.stride;
            self.rows[base..base + self.stride].fill(ALL_VISIBLE);
            self.max_non_air[slot as usize] = 0;
            slot
        } else {
            let slot =
                u32::try_from(self.max_non_air.len()).expect("occlusion column slab overflow");
            assert!(slot != EMPTY_SLOT, "occlusion column slab overflow");
            self.rows.resize(self.rows.len() + self.stride, ALL_VISIBLE);
            self.max_non_air.push(0);
            slot
        }
    }

    #[inline]
    fn free(&mut self, slot: u32) {
        self.free_slots.push(slot);
    }

    #[inline]
    fn column(&self, slot: u32) -> &[u64] {
        let base = slot as usize * self.stride;
        &self.rows[base..base + self.stride]
    }

    /// Number of bottom sections that may differ from `ALL_VISIBLE`.
    #[inline]
    fn scan_len(&self, slot: u32) -> usize {
        let m = usize::from(self.max_non_air[slot as usize]);
        if m == usize::from(u8::MAX) && self.stride > 256 {
            self.stride
        } else {
            m + 1
        }
    }

    /// Exact highest non-air section `y` for `slot` when `stride > 256` and
    /// `max_non_air[slot]` saturated at `u8::MAX`.
    #[cold]
    fn exact_max_non_air_y(&self, slot: u32) -> i32 {
        self.column(slot)
            .iter()
            .rposition(|&v| v != ALL_VISIBLE)
            .unwrap_or(0) as i32
    }

    fn clear(&mut self) {
        let shrink = self.max_non_air.capacity() > KEEP_GRID_MAX_LEN;
        self.rows.clear();
        self.max_non_air.clear();
        self.free_slots.clear();
        if shrink {
            self.rows.shrink_to_fit();
            self.max_non_air.shrink_to_fit();
            self.free_slots.shrink_to_fit();
        }
    }
}

/// VisGraph connectivity per column, one entry per section (bottom first).
/// A missing column or section connects every face.
struct Columns {
    /// The lowest block y of section 0 (`Level.getMinY`).
    min_y: i32,
    sections: i32,
    slab: ColumnSlab,
    /// Toroidal power-of-two direct-mapped cache for O(1) hash-free column
    /// lookups (`(wz & grid_mask) << grid_shift | (wx & grid_mask)`).
    grid: Box<[GridSlot]>,
    grid_mask: i32,
    grid_shift: u8,
    /// Authoritative `(wx, wz) -> slab slot` index for toroidal collisions
    /// (`overflow > 0`) and full scans/resyncs.
    map: FxHashMap<(i32, i32), u32>,
}

impl Columns {
    fn new(min_y: i32, sections: i32) -> Self {
        Self {
            min_y,
            sections,
            slab: ColumnSlab::new(sections),
            grid: Box::new([]),
            grid_mask: 0,
            grid_shift: 0,
            map: FxHashMap::default(),
        }
    }
    /// `SectionPos.of`: the section holding `pos`.
    fn section_of(&self, pos: DVec3) -> SectionKey {
        (
            (pos.x.floor() as i32) >> 4,
            (pos.y.floor() as i32 - self.min_y) >> 4,
            (pos.z.floor() as i32) >> 4,
        )
    }
    fn eye(&self, pos: DVec3) -> Eye {
        let cell = |c: f64| {
            let cell = c.rem_euclid(16.0) * f64::from(CELLS) / 16.0;
            (cell as i32).min(CELLS - 1)
        };
        Eye {
            section: self.section_of(pos),
            cell: [pos.x, pos.y - f64::from(self.min_y), pos.z].map(cell),
        }
    }
    fn rebuild_grid(&mut self, shift: u8) {
        let side = 1usize << shift;
        let len = side * side;
        if self.grid.len() != len {
            self.grid = vec![GridSlot::EMPTY; len].into_boxed_slice();
        } else {
            self.grid.fill(GridSlot::EMPTY);
        }
        self.grid_shift = shift;
        self.grid_mask = (side - 1) as i32;
        for (&(wx, wz), &slot) in &self.map {
            let idx = grid_index(wx, wz, self.grid_mask, self.grid_shift);
            let cell = &mut self.grid[idx];
            if cell.slot != EMPTY_SLOT {
                cell.overflow += 1;
            }
            cell.key_packed = pack_key(wx, wz);
            cell.slot = slot;
        }
    }
    fn insert_grid_new(&mut self, wx: i32, wz: i32, slot: u32) {
        let target = desired_grid_shift(self.map.len());
        if self.grid_mask == 0 || target > self.grid_shift {
            self.rebuild_grid(target);
            return;
        }
        let idx = grid_index(wx, wz, self.grid_mask, self.grid_shift);
        let cell = &mut self.grid[idx];
        if cell.slot != EMPTY_SLOT {
            cell.overflow += 1;
        }
        cell.key_packed = pack_key(wx, wz);
        cell.slot = slot;
    }
    #[inline(always)]
    fn get_slot(&self, wx: i32, wz: i32) -> u32 {
        let mask = self.grid_mask;
        if mask == 0 {
            debug_assert!(self.map.is_empty());
            return EMPTY_SLOT;
        }
        let cell = self.grid[grid_index(wx, wz, mask, self.grid_shift)];
        if cell.slot != EMPTY_SLOT && cell.key_packed == pack_key(wx, wz) {
            return cell.slot;
        }
        if cell.overflow == 0 {
            return EMPTY_SLOT;
        }
        self.map.get(&(wx, wz)).copied().unwrap_or(EMPTY_SLOT)
    }
    fn detach(&mut self, wx: i32, wz: i32) -> Option<u32> {
        let slot = self.map.remove(&(wx, wz))?;
        if self.grid_mask != 0 {
            let idx = grid_index(wx, wz, self.grid_mask, self.grid_shift);
            let cell = &mut self.grid[idx];
            if cell.slot != EMPTY_SLOT && cell.key_packed == pack_key(wx, wz) {
                cell.slot = EMPTY_SLOT;
            } else {
                debug_assert!(cell.overflow > 0);
                cell.overflow -= 1;
            }
        }
        Some(slot)
    }
    /// Whether the section's connectivity changed.
    fn set(&mut self, key: SectionKey, vis: u64) -> bool {
        if !(0..self.sections).contains(&key.1) {
            return false;
        }
        let y = key.1 as usize;
        let slot = self.get_slot(key.0, key.2);
        if slot == EMPTY_SLOT {
            if vis == ALL_VISIBLE {
                return false;
            }
            let new_slot = self.slab.alloc();
            let base = new_slot as usize * self.slab.stride;
            self.slab.rows[base + y] = vis;
            self.slab.max_non_air[new_slot as usize] = y.min(usize::from(u8::MAX)) as u8;
            self.map.insert((key.0, key.2), new_slot);
            self.insert_grid_new(key.0, key.2, new_slot);
            return true;
        }
        let base = slot as usize * self.slab.stride;
        let entry = &mut self.slab.rows[base + y];
        if *entry == vis {
            return false;
        }
        *entry = vis;
        if vis != ALL_VISIBLE {
            let max_y = &mut self.slab.max_non_air[slot as usize];
            if y > usize::from(*max_y) {
                *max_y = y.min(usize::from(u8::MAX)) as u8;
            }
            // Opportunistically promote an overflowed column into an empty
            // toroidal cell so future lookups avoid `map`.
            if self.grid_mask != 0 {
                let idx = grid_index(key.0, key.2, self.grid_mask, self.grid_shift);
                let cell = &mut self.grid[idx];
                if cell.slot == EMPTY_SLOT {
                    debug_assert!(cell.overflow > 0);
                    cell.key_packed = pack_key(key.0, key.2);
                    cell.slot = slot;
                    cell.overflow -= 1;
                }
            }
            return true;
        }
        let cur_max = usize::from(self.slab.max_non_air[slot as usize]);
        if y < cur_max {
            return true;
        }
        let scan_end = if cur_max == usize::from(u8::MAX) && self.slab.stride > 256 {
            self.slab.stride
        } else {
            y
        };
        match self.slab.rows[base..base + scan_end]
            .iter()
            .rposition(|&v| v != ALL_VISIBLE)
        {
            Some(new_max) => {
                self.slab.max_non_air[slot as usize] = new_max.min(usize::from(u8::MAX)) as u8;
            }
            None => {
                debug_assert!(
                    self.slab.rows[base..base + self.slab.stride]
                        .iter()
                        .all(|&v| v == ALL_VISIBLE)
                );
                let detached = self.detach(key.0, key.2);
                debug_assert_eq!(detached, Some(slot));
                self.slab.free(slot);
            }
        }
        true
    }
    #[inline]
    fn get(&self, key: SectionKey) -> u64 {
        let Ok(y) = usize::try_from(key.1) else {
            return ALL_VISIBLE;
        };
        if y >= self.slab.stride {
            return ALL_VISIBLE;
        }
        let slot = self.get_slot(key.0, key.2);
        if slot == EMPTY_SLOT {
            return ALL_VISIBLE;
        }
        self.slab.rows[slot as usize * self.slab.stride + y]
    }
    fn clear(&mut self) {
        let had_columns = !self.map.is_empty();
        self.map.clear();
        // The worker's own copy keeps the peak view's capacity otherwise, the same way the
        // render-side map did before `Occlusion::shrink_to_fit` (#19332): a clear happens on a
        // world close or a dimension change, so paying for the reallocation here is free.
        self.map.shrink_to_fit();
        self.slab.clear();
        if self.grid.len() > KEEP_GRID_MAX_LEN {
            self.grid = Box::new([]);
            self.grid_mask = 0;
            self.grid_shift = 0;
        } else if had_columns && self.grid_mask != 0 {
            self.grid.fill(GridSlot::EMPTY);
        }
    }
    fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::Set(key, vis) => {
                self.set(key, vis);
            }
            Edit::Clear => self.clear(),
        }
    }
    #[cfg(test)]
    fn assert_invariants(&self) {
        assert_eq!(
            self.slab.rows.len(),
            self.slab.max_non_air.len() * self.slab.stride,
            "slab rows length matches slot count * stride"
        );
        assert_eq!(
            self.map.len() + self.slab.free_slots.len(),
            self.slab.max_non_air.len(),
            "live + free slots equals allocated slots"
        );
        let free: FxHashSet<u32> = self.slab.free_slots.iter().copied().collect();
        assert_eq!(
            free.len(),
            self.slab.free_slots.len(),
            "no duplicate free slots"
        );
        for (&(wx, wz), &slot) in &self.map {
            assert!((slot as usize) < self.slab.max_non_air.len());
            assert!(!free.contains(&slot), "live slot {slot} in free list");
            let col = self.slab.column(slot);
            let exact_max = col
                .iter()
                .rposition(|&v| v != ALL_VISIBLE)
                .expect("live column has at least one non-air section");
            assert_eq!(
                usize::from(self.slab.max_non_air[slot as usize]),
                exact_max.min(usize::from(u8::MAX)),
                "max_non_air mismatch for ({wx}, {wz})"
            );
            if self.slab.max_non_air[slot as usize] == u8::MAX && self.slab.stride > 256 {
                assert_eq!(self.slab.exact_max_non_air_y(slot), exact_max as i32);
            }
            assert_eq!(self.get_slot(wx, wz), slot);
        }
        if self.grid_mask == 0 {
            assert!(self.map.is_empty(), "empty grid mask with live columns");
        } else {
            let side = 1usize << self.grid_shift;
            assert_eq!(self.grid.len(), side * side);
            assert_eq!(self.grid_mask, (side - 1) as i32);
            let mut counts = vec![0usize; self.grid.len()];
            for &(wx, wz) in self.map.keys() {
                counts[grid_index(wx, wz, self.grid_mask, self.grid_shift)] += 1;
            }
            for (idx, (&cell, &expected)) in self.grid.iter().zip(&counts).enumerate() {
                let present = usize::from(cell.slot != EMPTY_SLOT);
                assert_eq!(
                    present + cell.overflow as usize,
                    expected,
                    "toroidal cell {idx} accounting mismatch"
                );
                if cell.slot != EMPTY_SLOT {
                    let wx = cell.key_packed as u32 as i32;
                    let wz = (cell.key_packed >> 32) as u32 as i32;
                    assert_eq!(
                        grid_index(wx, wz, self.grid_mask, self.grid_shift),
                        idx,
                        "cached key in wrong toroidal cell"
                    );
                    assert_eq!(
                        self.map.get(&(wx, wz)).copied(),
                        Some(cell.slot),
                        "cached slot disagrees with authoritative map"
                    );
                }
            }
        }
    }
}

/// Reusable per-search scratch buffers held by the worker thread (and
/// `Occlusion` for render-thread partial updates and fallback searches),
/// avoiding per-search heap allocations.
#[derive(Default)]
struct SearchScratch {
    /// Per `(dz * side + dx)` column in the searched box: slab slot index in
    /// `ColumnSlab::rows`, or `EMPTY_SLOT` when the column is absent.
    col_slots: Vec<u32>,
    /// Per column of an octant's layer and height in it: the lines entering
    /// along x, left there by the layer before.
    along_x: Vec<Span>,
    /// Per height: the lines entering along z, left there by the row before.
    along_z: Vec<Span>,
    /// Distances from the camera along x and z, and along y.
    along: Vec<(Distances, Distances)>,
    upright: Vec<Distances>,
    /// The queue of a partial update.
    queue: VecDeque<QueueNode>,
}

#[derive(Clone, Copy)]
enum Edit {
    Set(SectionKey, u64),
    Clear,
}

/// A section whose connectivity changed, and whether that opened any of it.
type Changed = (SectionKey, bool);

#[derive(Clone, Copy)]
struct QueueNode {
    index: u32,
    ux: u16,
    uy: u16,
    uz: u16,
}

/// One search's result over the box around the camera: vanilla's
/// `GraphStorage.sectionToNodeMap`, as dense arrays.
#[derive(Default)]
struct Graph {
    from: SectionKey,
    /// The camera's cell of that section (`Eye`).
    cell: [i32; 3],
    radius: i32,
    /// Precomputed `from.0 - radius` and `from.2 - radius` for branch-minimal indexing.
    origin_x: i32,
    origin_z: i32,
    /// Precomputed `2 * radius + 1` (0 until searched).
    side: u32,
    /// Precomputed `height as u32` (0 until searched).
    height_u: u32,
    /// The world: lowest block y and height in sections.
    min_y: i32,
    sections: i32,
    /// The searched box: lowest section y and its height in sections.
    y0: i32,
    height: i32,
    /// Per cell: `REACHED`, and the directions travelled from the camera to
    /// it (`Node.directions`).
    directions: Vec<u8>,
    /// Per cell: the faces it was entered through, one bit per face
    /// (`Node.sourceDirections`, as the faces rather than the steps); none for
    /// the camera's.
    entered: Vec<u8>,
    /// `REACHED` of each cell again, a bit each at `index` (32 a word, lowest
    /// bit first): the GPU's copy (`Occlusion::reach`), written with it
    /// (`set_reached`).
    bits: Vec<u32>,
    /// Whether any section in the searched top layer was reached. Sections
    /// above a clamped box use this conservative sky-band answer.
    sky_reached: bool,
}

/// Directions of straight lines from the camera's cell within one octant
/// (no component leads back towards it): the range of each of the ratios y/x,
/// z/x and y/z. Empty when a range is.
#[derive(Clone, Copy)]
struct Span {
    lo: [f32; 3],
    hi: [f32; 3],
}

impl Span {
    const NONE: Self = Self {
        lo: [f32::INFINITY; 3],
        hi: [-1.0; 3],
    };
    /// Crossing a section from one face to the opposite one, a line moves at
    /// most as far along the other two axes. Per axis, with room for rounding.
    const STRAIGHT: [Self; 3] = {
        const LESS: f32 = 0.999;
        const MORE: f32 = 1.001;
        const ANY: f32 = f32::INFINITY;
        [
            Self {
                lo: [0.0; 3],
                hi: [MORE, MORE, ANY],
            },
            Self {
                lo: [LESS, 0.0, LESS],
                hi: [ANY; 3],
            },
            Self {
                lo: [0.0, LESS, 0.0],
                hi: [ANY, ANY, MORE],
            },
        ]
    };
    /// Every line that ends `x`, `y` and `z` away.
    #[inline(always)]
    fn to(x: &Distance, y: &Distance, z: &Distance) -> Self {
        Self {
            lo: [y.min * x.inv_max, z.min * x.inv_max, y.min * z.inv_max],
            hi: [y.max * x.inv_min, z.max * x.inv_min, y.max * z.inv_min],
        }
    }
    #[inline(always)]
    fn is_empty(&self) -> bool {
        (self.lo[0] > self.hi[0]) | (self.lo[1] > self.hi[1]) | (self.lo[2] > self.hi[2])
    }
    #[inline(always)]
    fn and(&self, other: &Self) -> Self {
        Self {
            lo: std::array::from_fn(|c| larger(self.lo[c], other.lo[c])),
            hi: std::array::from_fn(|c| smaller(self.hi[c], other.hi[c])),
        }
    }
    /// The smallest span holding both.
    #[inline(always)]
    fn or(&self, other: &Self) -> Self {
        Self {
            lo: std::array::from_fn(|c| smaller(self.lo[c], other.lo[c])),
            hi: std::array::from_fn(|c| larger(self.hi[c], other.hi[c])),
        }
    }
}

/// `f32::max` and `f32::min` without their NaN handling: one instruction each.
#[inline(always)]
fn larger(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}
#[inline(always)]
fn smaller(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

/// How far along one axis a line from the camera's cell goes, in sections.
#[derive(Clone, Copy)]
struct Distance {
    min: f32,
    max: f32,
    inv_min: f32,
    inv_max: f32,
}

impl Distance {
    fn new(min: f32, max: f32) -> Self {
        let min = min.max(0.0);
        Self {
            min,
            max,
            inv_min: 1.0 / min,
            inv_max: 1.0 / max,
        }
    }
}

/// Where a search is from: the camera's section, and which of its [`CELLS`]
/// along x, y and z the camera is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Eye {
    section: SectionKey,
    cell: [i32; 3],
}

/// How far it is to the `n`th section along an axis, anywhere in it or on its
/// face towards the camera.
#[derive(Clone, Copy)]
struct Distances {
    section: Distance,
    face: Distance,
}

impl Distances {
    /// From the camera's `cell` of its section, going the `positive` way.
    fn new(n: i32, cell: i32, positive: bool) -> Self {
        // How much of its own section is behind the camera, at least and at most.
        let behind = if positive { cell } else { CELLS - 1 - cell };
        let least = behind as f32 / CELLS as f32 - SLACK;
        let most = (behind + 1) as f32 / CELLS as f32 + SLACK;
        let n = n as f32;
        Self {
            section: Distance::new(n - most, n + 1.0 - least),
            face: Distance::new(n - most, n - least),
        }
    }
}

impl Graph {
    #[inline]
    fn node(&self, key: SectionKey) -> Option<QueueNode> {
        let ux = key.0.wrapping_sub(self.origin_x) as u32;
        let uz = key.2.wrapping_sub(self.origin_z) as u32;
        let uy = key.1.wrapping_sub(self.y0) as u32;
        if ux >= self.side || uz >= self.side || uy >= self.height_u {
            return None;
        }
        let index = (uz * self.side + ux) * self.height_u + uy;
        Some(QueueNode {
            index,
            ux: ux as u16,
            uy: uy as u16,
            uz: uz as u16,
        })
    }
    #[cfg(test)]
    #[inline]
    fn index(&self, key: SectionKey) -> Option<usize> {
        self.node(key).map(|n| n.index as usize)
    }
    /// Whether the camera is more than [`JUMP`] outside the searched cell.
    fn jumped(&self, camera: DVec3) -> bool {
        let size = 16.0 / f64::from(CELLS);
        let corner = [
            self.from.0 * 16,
            self.from.1 * 16 + self.min_y,
            self.from.2 * 16,
        ];
        camera.to_array().into_iter().enumerate().any(|(a, at)| {
            let low = f64::from(corner[a]) + f64::from(self.cell[a]) * size;
            at < low - JUMP || at > low + size + JUMP
        })
    }
    /// Whether cell `i` was reached, reading the 8x denser L1-resident `bits`
    /// array kept in lockstep with `directions` by `set_reached`.
    #[inline(always)]
    fn is_reached(&self, i: usize) -> bool {
        (self.bits[i >> 5] >> (i & 31)) & 1 != 0
    }
    /// Whether `key` is reached by this graph, reading the 8x denser
    /// L1-resident `bits` array kept in lockstep with `directions` by
    /// `set_reached`.
    #[inline]
    fn contains_bit(&self, key: SectionKey) -> bool {
        let ux = key.0.wrapping_sub(self.origin_x) as u32;
        let uz = key.2.wrapping_sub(self.origin_z) as u32;
        if ux >= self.side || uz >= self.side {
            return false;
        }
        let uy = key.1.wrapping_sub(self.y0) as u32;
        if uy < self.height_u {
            let i = ((uz * self.side + ux) * self.height_u + uy) as usize;
            self.is_reached(i)
        } else {
            // Everything above the highest non-air section is open sky. A
            // full search can reach that layer from a neighbouring column,
            // so checking only this column's top cell can hide an upper
            // section that is visible through the open layer. Once any top
            // cell is reached, conservatively keep the whole sky band visible.
            self.sky_reached
                && key.1 >= self.y0 + self.height
                && (0..=self.sections).contains(&key.1)
        }
    }
    /// Cell `i` is reached, having travelled `directions` (`REACHED` among
    /// them): the one writer of `REACHED`, so `bits` say what `directions` do.
    #[inline(always)]
    fn set_reached(&mut self, i: usize, directions: u8) {
        debug_assert!(directions & REACHED != 0);
        self.directions[i] = directions;
        self.bits[i >> 5] |= 1 << (i & 31);
    }
    /// The full search from the camera (vanilla's `scheduleFullUpdate`).
    fn search(&mut self, columns: &Columns, eye: Eye, radius: i32, scratch: &mut SearchScratch) {
        let from = eye.section;
        let origin_x = from.0 - radius;
        let origin_z = from.2 - radius;
        let side = (2 * radius + 1) as usize;
        self.from = from;
        self.cell = eye.cell;
        self.radius = radius;
        self.origin_x = origin_x;
        self.origin_z = origin_z;
        self.side = side as u32;
        self.min_y = columns.min_y;
        self.sections = columns.sections;
        self.y0 = -1;

        let area = side * side;
        scratch.col_slots.resize(area, EMPTY_SLOT);
        let compute_clamp = from.1 < columns.sections;
        let mut max_non_air_y = 0;
        if columns.map.is_empty() {
            scratch.col_slots.fill(EMPTY_SLOT);
        } else {
            debug_assert_ne!(columns.grid_mask, 0);
            let grid = &columns.grid;
            let mask = columns.grid_mask;
            let shift = columns.grid_shift;
            let wide_sections = columns.sections > 256;
            for dz in 0..side {
                let wz = origin_z + dz as i32;
                let z_base = ((wz & mask) as usize) << shift;
                let wz_hi = u64::from(wz as u32) << 32;
                let row_out = &mut scratch.col_slots[dz * side..(dz + 1) * side];
                for (dx, slot_out) in row_out.iter_mut().enumerate() {
                    let wx = origin_x + dx as i32;
                    let cell = grid[z_base | ((wx & mask) as usize)];
                    let slot = if cell.slot != EMPTY_SLOT
                        && cell.key_packed == (u64::from(wx as u32) | wz_hi)
                    {
                        cell.slot
                    } else if cell.overflow == 0 {
                        EMPTY_SLOT
                    } else {
                        columns.map.get(&(wx, wz)).copied().unwrap_or(EMPTY_SLOT)
                    };
                    *slot_out = slot;
                    if compute_clamp && slot != EMPTY_SLOT {
                        let m = columns.slab.max_non_air[slot as usize];
                        let col_max = if wide_sections && m == u8::MAX {
                            columns.slab.exact_max_non_air_y(slot)
                        } else {
                            i32::from(m)
                        };
                        if col_max > max_non_air_y {
                            max_non_air_y = col_max;
                        }
                    }
                }
            }
        }
        if compute_clamp {
            let top_y = max_non_air_y.max(from.1);
            self.height = (top_y + 3).max(3).min(columns.sections + 2);
        } else {
            self.height = columns.sections + 2;
        }
        self.height_u = self.height as u32;
        let h = self.height as usize;
        let size = side * side * h;
        self.directions.clear();
        self.directions.resize(size, 0);
        self.bits.clear();
        self.bits.resize(size.div_ceil(32), 0);
        self.entered.clear();
        self.entered.resize(size, 0);
        self.sky_reached = false;
        let sections = columns.sections;
        // With the camera above or below the world (no section there), every
        // section of its top (bottom) layer is entered through the outer face,
        // as `initializeQueueForFullUpdate` seeds them.
        let (down, up) = (from.1 - self.y0, self.y0 + self.height - 1 - from.1);
        for upward in [false, true] {
            let (first, last) = match upward {
                _ if (0..sections).contains(&from.1) => (0, if upward { up } else { down }),
                false if from.1 >= sections => (from.1 - (sections - 1), down),
                true if from.1 < 0 => (-from.1, up),
                _ => continue,
            };
            scratch.upright.clear();
            scratch
                .upright
                .extend((first..=last + 1).map(|n| Distances::new(n, eye.cell[1], upward)));
            for (east, south) in [(false, false), (false, true), (true, false), (true, true)] {
                let flat = |cell, positive| {
                    (0..=radius + 1).map(move |n| Distances::new(n, cell, positive))
                };
                scratch.along.clear();
                scratch
                    .along
                    .extend(flat(eye.cell[0], east).zip(flat(eye.cell[2], south)));
                self.search_octant(columns, scratch, [east, upward, south], first);
            }
        }
    }
    /// What lines that go the `positive` way along x, y and z reach, each
    /// section after the three it can be entered from. `first`: how many
    /// sections up or down the world starts, 0 with the camera in it.
    fn search_octant(
        &mut self,
        columns: &Columns,
        scratch: &mut SearchScratch,
        positive: [bool; 3],
        first: i32,
    ) {
        let SearchScratch {
            col_slots,
            along_x,
            along_z,
            along,
            upright,
            ..
        } = scratch;
        let (side, radius) = (self.side as usize, self.radius as usize);
        let layers = upright.len() - 1;
        let sign = positive.map(|p| if p { 1 } else { -1 });
        // The direction stepped in along x, y and z, and the connection from
        // the face entered by one to the face left by another.
        let step = [
            4 + usize::from(positive[0]),
            usize::from(positive[1]),
            2 + usize::from(positive[2]),
        ];
        let links: [[u64; 3]; 3] =
            std::array::from_fn(|i| std::array::from_fn(|o| 1 << ((step[i] ^ 1) * 6 + step[o])));
        let top = self.y0 + self.height - 1;
        let stride = columns.slab.stride;
        along_x.clear();
        along_x.resize((radius + 1) * layers, Span::NONE);
        for x in 0..=radius {
            along_z.clear();
            along_z.resize(layers, Span::NONE);
            let mut live = false;
            for z in 0..=radius {
                let ux = (self.radius + sign[0] * x as i32) as usize;
                let uz = (self.radius + sign[2] * z as i32) as usize;
                let column = uz * side + ux;
                let rows = match col_slots[column] {
                    EMPTY_SLOT => &[][..],
                    slot => &columns.slab.rows[slot as usize * stride..][..stride],
                };
                let along_x = &mut along_x[z * layers..][..layers];
                let mut along_y = if first > 0 {
                    Span::to(&along[x].0.section, &upright[0].face, &along[z].1.section)
                } else {
                    Span::NONE
                };
                let travelled = REACHED | u8::from(x > 0) << step[0] | u8::from(z > 0) << step[2];
                for layer in 0..layers {
                    let entering = [along_x[layer], along_y, along_z[layer]];
                    let entered = [0, 1, 2].map(|a: usize| !entering[a].is_empty());
                    let start = first == 0 && x == 0 && z == 0 && layer == 0;
                    if !(entered[0] | entered[1] | entered[2] | start) {
                        continue;
                    }
                    let y = self.from.1 + sign[1] * (first + layer as i32);
                    let i = column * self.height as usize + (y - self.y0) as usize;
                    self.sky_reached |= y == top;
                    let vertical = u8::from(first > 0 || layer > 0) << step[1];
                    self.set_reached(i, travelled | vertical);
                    for axis in 0..3 {
                        self.entered[i] |= u8::from(entered[axis]) << (step[axis] ^ 1);
                    }
                    let vis = usize::try_from(y)
                        .ok()
                        .and_then(|y| rows.get(y).copied())
                        .unwrap_or(ALL_VISIBLE);
                    let (sx, sy, sz) = (&along[x].0, &upright[layer], &along[z].1);
                    let leaving = |out: usize| {
                        let open =
                            [0, 1, 2].map(|i: usize| entered[i] & (vis & links[i][out] != 0));
                        if !(open[0] | open[1] | open[2] | start) {
                            return Span::NONE;
                        }
                        let face = match out {
                            0 => Span::to(&along[x + 1].0.face, &sy.section, &sz.section),
                            1 => Span::to(&sx.section, &upright[layer + 1].face, &sz.section),
                            _ => Span::to(&sx.section, &sy.section, &along[z + 1].1.face),
                        };
                        if start {
                            return face;
                        }
                        let mut span = Span::NONE;
                        for i in 0..3 {
                            if open[i] {
                                let mut through = entering[i].and(&face);
                                if i == out {
                                    through = through.and(&Span::STRAIGHT[i]);
                                }
                                if !through.is_empty() {
                                    span = span.or(&through);
                                }
                            }
                        }
                        span
                    };
                    let next = [leaving(0), leaving(1), leaving(2)];
                    live |= !next[0].is_empty();
                    [along_x[layer], along_y, along_z[layer]] = next;
                }
            }
            if !live && first == 0 {
                break;
            }
        }
    }
    /// A partial update, as vanilla's `runUpdates`: take nodes from the queue
    /// and step through every face their entry faces connect to, away from the
    /// camera. A step into a section already reached adds the face it enters
    /// through, and leads on from there again. It keeps no directions, so it
    /// also reaches sections out of sight, until the next full search lands.
    /// Whether it reached a cell it had not.
    fn propagate(
        &mut self,
        queue: &mut VecDeque<QueueNode>,
        vis: impl Fn(SectionKey) -> u64,
    ) -> bool {
        let mut grew = false;
        let stride_x = self.height_u as usize;
        let stride_z = (self.side * self.height_u) as usize;
        let max_u = self.side.saturating_sub(1) as u16;
        let top_uy = self.height_u.saturating_sub(1) as u16;

        while let Some(node) = queue.pop_front() {
            let i = node.index as usize;
            let (ux, uy, uz) = (node.ux, node.uy, node.uz);
            if uy == top_uy {
                self.sky_reached = true;
            }
            let key = (
                self.origin_x + i32::from(ux),
                self.y0 + i32::from(uy),
                self.origin_z + i32::from(uz),
            );
            let entered = self.entered[i];
            let exits = if entered == 0 {
                0x3f
            } else {
                let v = vis(key);
                if v == ALL_VISIBLE {
                    0x3f
                } else if v == 0 {
                    continue;
                } else {
                    let mut m = entered;
                    let mut out = 0u8;
                    while m != 0 {
                        let face = m.trailing_zeros();
                        out |= (v >> (face * 6)) as u8;
                        m &= m - 1;
                    }
                    out & 0x3f
                }
            };
            if exits == 0 {
                continue;
            }
            let directions = self.directions[i];
            // Block steps opposite any already-travelled direction (`d ^ 1`).
            let blocked = ((directions & 0x15) << 1) | ((directions & 0x2a) >> 1);
            let mut mask = exits & !blocked;
            if mask == 0 {
                continue;
            }
            while mask != 0 {
                let d = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let (n, nux, nuy, nuz) = match d {
                    0 => {
                        if uy == 0 {
                            continue;
                        }
                        (i - 1, ux, uy - 1, uz)
                    }
                    1 => {
                        if uy == top_uy {
                            continue;
                        }
                        (i + 1, ux, uy + 1, uz)
                    }
                    2 => {
                        if uz == 0 {
                            continue;
                        }
                        (i - stride_z, ux, uy, uz - 1)
                    }
                    3 => {
                        if uz == max_u {
                            continue;
                        }
                        (i + stride_z, ux, uy, uz + 1)
                    }
                    4 => {
                        if ux == 0 {
                            continue;
                        }
                        (i - stride_x, ux - 1, uy, uz)
                    }
                    _ => {
                        if ux == max_u {
                            continue;
                        }
                        (i + stride_x, ux + 1, uy, uz)
                    }
                };
                if !self.is_reached(n) {
                    self.set_reached(n, directions | 1 << d);
                    self.entered[n] = 1 << (d ^ 1);
                    queue.push_back(QueueNode {
                        index: n as u32,
                        ux: nux,
                        uy: nuy,
                        uz: nuz,
                    });
                    grew = true;
                } else if self.entered[n] & 1 << (d ^ 1) == 0 {
                    // Another way in may lead on to more.
                    self.entered[n] |= 1 << (d ^ 1);
                    queue.push_back(QueueNode {
                        index: n as u32,
                        ux: nux,
                        uy: nuy,
                        uz: nuz,
                    });
                }
            }
        }
        grew
    }
}

/// The graph `Occlusion::contains` reads, for GPU culling's copy
/// (gfx/gpu_culling.rs): its searched box (`Graph::index`), the level's height
/// in sections, whether the search reached the box's top layer (the sky band
/// above a clamped box), and its cells' `REACHED` as bits.
#[derive(Clone, Copy)]
pub struct Reach<'a> {
    /// `Occlusion::generation` when it was taken.
    pub generation: u64,
    pub from_x: i32,
    pub from_z: i32,
    pub radius: i32,
    pub y0: i32,
    pub height: i32,
    pub sections: i32,
    pub sky_reached: bool,
    pub bits: &'a [u32],
}

#[cfg(test)]
impl Reach<'_> {
    /// gpu_culling.wgsl's `reached`, statement for statement: what
    /// `Graph::contains_bit` answers.
    #[inline]
    pub fn contains(&self, key: SectionKey) -> bool {
        let r = self.radius;
        if r < 0 {
            return false;
        }
        let side = (2 * r + 1) as u32;
        let ux = key.0.wrapping_sub(self.from_x - r) as u32;
        let uz = key.2.wrapping_sub(self.from_z - r) as u32;
        if ux >= side || uz >= side {
            return false;
        }
        let uy = key.1.wrapping_sub(self.y0) as u32;
        let h = self.height.max(0) as u32;
        if uy < h {
            let i = ((uz * side + ux) * h + uy) as usize;
            (self.bits[i >> 5] >> (i & 31)) & 1 != 0
        } else {
            self.sky_reached
                && key.1 >= self.y0 + self.height
                && (0..=self.sections).contains(&key.1)
        }
    }
}

struct Job {
    edits: Vec<Edit>,
    eye: Eye,
    radius: i32,
    /// Buffers to reuse.
    graph: Graph,
}

/// The thread that runs full searches over its own copy of the columns.
struct Worker {
    jobs: Sender<Job>,
    done: Receiver<(Graph, Vec<Edit>, Duration)>,
}

impl Worker {
    fn spawn(min_y: i32, sections: i32) -> Option<Self> {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done) = mpsc::channel();
        std::thread::Builder::new()
            .name("occlusion".into())
            .spawn(move || {
                let mut columns = Columns::new(min_y, sections);
                let mut scratch = SearchScratch::default();
                loop {
                    let mut job = match job_rx.recv_timeout(horizon_threads::RELEASE_POLL) {
                        Ok(job) => job,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            // Between jobs is when this worker can give the peak's pages back
                            // (#19332); the scratch and the columns are kept across the ask.
                            horizon_threads::release_if_asked();
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let started = Instant::now();
                    for edit in job.edits.drain(..) {
                        columns.apply(edit);
                    }
                    job.graph
                        .search(&columns, job.eye, job.radius, &mut scratch);
                    let took = started.elapsed();
                    if done_tx.send((job.graph, job.edits, took)).is_err() {
                        break;
                    }
                    // Asked to give memory back between jobs: this worker keeps the columns and
                    // the search's scratch, and holds them for a whole render distance cycle
                    // otherwise (#19332).
                    horizon_threads::release_if_asked();
                }
            })
            .ok()?;
        Some(Self { jobs, done })
    }
}

/// A new value for `Occlusion::generation`, unique in the process: a copy made
/// from an older `Occlusion` (another level's) never matches. As gfx.rs
/// `next_block_entity_revision`.
fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct Occlusion {
    /// The render thread's copy, for partial updates (and searches when the
    /// worker is gone).
    columns: Columns,
    /// Edits the worker has not been sent yet.
    edits: Vec<Edit>,
    /// A full search is due: sections changed since the last one started.
    dirty: bool,
    /// Something opened since then: the search due does not wait for `rested`.
    urgent: bool,
    /// When a search due only to closed sections may start.
    rested: Instant,
    /// The last finished search; `None` until one finishes, or after the
    /// columns were cleared.
    graph: Option<Graph>,
    spare: Graph,
    worker: Option<Worker>,
    /// Where the running search is from, and its radius.
    running: Option<(Eye, i32)>,
    /// The running search started before the columns were cleared: drop it.
    discard: bool,
    /// Where the last search started was from, and its radius.
    searched: Option<(Eye, i32)>,
    /// Sections changed since `graph`'s search started, to propagate from.
    changed: Vec<Changed>,
    /// Sections changed since the running search started: they propagate into
    /// its graph when it lands.
    changed_late: Vec<Changed>,
    scratch: SearchScratch,
    /// Changes whenever `contains` may answer differently (`generation`).
    generation: u64,
    /// Set when edits were dropped; the next search resends every column.
    resync: bool,
    /// Full searches started, and the one `graph` is from.
    started: u64,
    landed: u64,
}

impl Occlusion {
    /// The world's lowest block y and its height in sections.
    pub fn new(min_y: i32, sections: i32) -> Self {
        Self {
            columns: Columns::new(min_y, sections),
            edits: Vec::new(),
            dirty: true,
            urgent: false,
            rested: Instant::now(),
            graph: None,
            spare: Graph::default(),
            worker: Worker::spawn(min_y, sections),
            running: None,
            discard: false,
            searched: None,
            changed: Vec::new(),
            changed_late: Vec::new(),
            scratch: SearchScratch::default(),
            generation: next_generation(),
            resync: false,
            started: 0,
            landed: 0,
        }
    }
    pub fn set(&mut self, key: SectionKey, vis: u64) {
        let before = self.columns.get(key);
        if self.columns.set(key, vis) {
            let opened = vis & !before != 0;
            self.urgent |= opened;
            self.changed(key, vis, opened);
        }
    }
    fn changed(&mut self, key: SectionKey, vis: u64, opened: bool) {
        self.dirty = true;
        if self.edits.len() >= EDIT_CAP || self.changed.len() >= EDIT_CAP {
            // nobody drains these with cave culling off
            self.resync = true;
            self.urgent = true;
            self.edits.clear();
            self.changed.clear();
            self.changed_late.clear();
        }
        if self.resync {
            return;
        }
        self.edits.push(Edit::Set(key, vis));
        self.changed.push((key, opened));
        if self.running.is_some() {
            self.changed_late.push((key, opened));
        }
    }
    fn resync_edits(&mut self) {
        self.resync = false;
        self.edits.clear();
        self.edits.push(Edit::Clear);
        for (&(x, z), &slot) in &self.columns.map {
            let col = self.columns.slab.column(slot);
            let top = self.columns.slab.scan_len(slot);
            for (y, &vis) in col[..top].iter().enumerate() {
                if vis != ALL_VISIBLE {
                    self.edits.push(Edit::Set((x, y as i32, z), vis));
                }
            }
        }
    }
    /// Every section of the column `x`, `z` goes (sees through every face).
    pub fn remove_column(&mut self, x: i32, z: i32) {
        let Some(slot) = self.columns.detach(x, z) else {
            return;
        };
        let base = slot as usize * self.columns.slab.stride;
        let top = self.columns.slab.scan_len(slot);
        for y in 0..top {
            if self.columns.slab.rows[base + y] != ALL_VISIBLE {
                self.changed((x, y as i32, z), ALL_VISIBLE, true);
            }
        }
        self.columns.slab.free(slot);
    }
    /// `remove_column` for each of `gone`. When they are every column it holds (a
    /// teleport drops the whole view), the old graph says nothing about what arrives
    /// next: it starts over as `clear` does instead of seeing through each removed
    /// section one edit at a time (some 90 000 at render distance 32).
    pub fn remove_columns(&mut self, gone: &FxHashSet<(i32, i32)>) {
        if self.columns.map.keys().all(|column| gone.contains(column)) {
            self.clear();
            return;
        }
        for &(x, z) in gone {
            self.remove_column(x, z);
        }
    }
    pub fn clear(&mut self) {
        self.columns.clear();
        self.edits.clear();
        self.edits.push(Edit::Clear);
        self.resync = false;
        self.dirty = true;
        // Another world: the old graph says nothing about it. Without one, every
        // section was visible already, and stays so.
        if let Some(graph) = self.graph.take() {
            self.spare = graph;
            self.generation = next_generation();
        }
        self.searched = None;
        self.discard = self.running.is_some();
        self.changed.clear();
        self.changed_late.clear();
    }
    /// Gives back the capacity the columns map and lists grew to but no
    /// longer use (`Renderer::clear_sections` on a world close or a section
    /// reload, #19332).
    pub fn shrink_to_fit(&mut self) {
        self.columns.map.shrink_to_fit();
        self.edits.shrink_to_fit();
        self.changed.shrink_to_fit();
        self.changed_late.shrink_to_fit();
        // The search buffers are sized by the box the peak view searched (`SearchScratch`):
        // after the store is cleared they hold the old box's capacity (#19332).
        self.scratch.col_slots.shrink_to_fit();
        self.scratch.along_x.shrink_to_fit();
        self.scratch.along_z.shrink_to_fit();
        self.scratch.queue.shrink_to_fit();
    }
    /// Whether `key` is visible from the camera. Without a usable graph
    /// (before the first search lands, or with the camera somewhere the graph
    /// never reached) every section is.
    #[inline]
    pub fn contains(&self, key: SectionKey) -> bool {
        self.graph.as_ref().is_none_or(|g| g.contains_bit(key))
    }
    /// Whether the current graph knows that `key` is visible from
    /// `camera_section`. Unknown is returned when the graph is absent, was
    /// searched from another section, or does not cover the queried section.
    pub fn visible_for_camera(&self, key: SectionKey, camera_section: SectionKey) -> Option<bool> {
        let graph = self.graph.as_ref()?;
        if graph.from != camera_section {
            return None;
        }
        let dx = i64::from(key.0) - i64::from(graph.from.0);
        let dz = i64::from(key.2) - i64::from(graph.from.2);
        if dx.abs() > i64::from(graph.radius)
            || dz.abs() > i64::from(graph.radius)
            || key.1 < graph.y0
            || key.1 > graph.sections
        {
            return None;
        }
        Some(graph.contains_bit(key))
    }
    /// Changes whenever `contains` may answer differently: a search landed, a
    /// partial update reached more sections, or the graph went.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// The number of the first full search that knows every `set` so far.
    pub fn search_with_edits(&self) -> u64 {
        self.started + u64::from(self.dirty)
    }
    /// The number of the full search the graph is from.
    pub fn landed_search(&self) -> u64 {
        self.landed
    }
    /// Whether the graph is the last camera's, with no search running or due.
    pub fn is_current(&self) -> bool {
        self.graph.is_some() && self.running.is_none() && !self.dirty
    }
    /// The graph `contains` reads; `None` while every section counts as
    /// visible.
    pub fn reach(&self) -> Option<Reach<'_>> {
        self.graph.as_ref().map(|g| Reach {
            generation: self.generation,
            from_x: g.from.0,
            from_z: g.from.2,
            radius: g.radius,
            y0: g.y0,
            height: g.height,
            sections: g.sections,
            sky_reached: g.sky_reached,
            bits: &g.bits,
        })
    }
    /// The bits `reach` exports are the cells' `REACHED`, cell for cell.
    #[cfg(any(test, debug_assertions))]
    pub fn reach_is_exact(&self) -> bool {
        self.graph.as_ref().is_none_or(|g| {
            g.bits.len() == g.directions.len().div_ceil(32)
                && g.directions
                    .iter()
                    .enumerate()
                    .all(|(i, &d)| (d & REACHED != 0) == ((g.bits[i / 32] >> (i % 32)) & 1 != 0))
        })
    }
    /// Take a finished search, propagate changed sections into the graph,
    /// and start a search when sections changed or the camera moved to
    /// another cell. Never waits for the worker.
    pub fn update(&mut self, camera: DVec3, radius: i32) {
        let eye = self.columns.eye(camera);
        let from = eye.section;
        self.collect(false);
        self.propagate_changes();
        if self.running.is_none() && self.search_due(eye, radius) {
            self.start(eye, radius);
        }
        // A graph that never reached the camera's section hides everything
        // around it, and one from far off hides what is in sight here: until
        // the new one lands, cull by the frustum alone.
        if self
            .graph
            .as_ref()
            .is_some_and(|g| g.jumped(camera) || (g.from != from && !g.contains_bit(from)))
            && let Some(graph) = self.graph.take()
        {
            self.spare = graph;
            self.generation = next_generation();
        }
    }
    fn search_due(&self, eye: Eye, radius: i32) -> bool {
        self.searched != Some((eye, radius))
            || (self.dirty
                && (self.urgent || self.graph.is_none() || Instant::now() >= self.rested))
    }
    fn start(&mut self, eye: Eye, radius: i32) {
        self.dirty = false;
        self.urgent = false;
        self.searched = Some((eye, radius));
        self.started += 1;
        if self.resync {
            self.resync_edits();
        }
        let mut graph = std::mem::take(&mut self.spare);
        if let Some(worker) = &self.worker {
            let job = Job {
                edits: std::mem::take(&mut self.edits),
                eye,
                radius,
                graph,
            };
            match worker.jobs.send(job) {
                Ok(()) => {
                    self.running = Some((eye, radius));
                    self.changed_late.clear();
                    return;
                }
                Err(mpsc::SendError(job)) => {
                    graph = job.graph;
                    log::warn!(
                        "Horizon: the occlusion worker stopped; culling on the render thread"
                    );
                    self.worker = None;
                }
            }
        }
        self.edits.clear();
        let started = Instant::now();
        graph.search(&self.columns, eye, radius, &mut self.scratch);
        self.land(graph, started.elapsed());
    }
    fn collect(&mut self, wait: bool) {
        let Some(worker) = &self.worker else { return };
        if self.running.is_none() {
            return;
        }
        let result = if wait {
            worker.done.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            worker.done.try_recv()
        };
        match result {
            Ok((graph, edits, took)) => {
                self.running = None;
                if self.edits.is_empty() {
                    self.edits = edits;
                }
                if std::mem::take(&mut self.discard) {
                    self.spare = graph;
                    return;
                }
                self.land(graph, took);
                self.changed.clear();
                self.changed.append(&mut self.changed_late);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                // The edits it held are lost with it: search here from now on.
                self.worker = None;
                self.running = None;
                self.discard = false;
                self.dirty = true;
            }
        }
    }
    fn land(&mut self, graph: Graph, took: Duration) {
        self.landed = self.started;
        self.rested = Instant::now() + (took * SEARCH_REST).clamp(SEARCH_GAP.0, SEARCH_GAP.1);
        if let Some(old) = self.graph.replace(graph) {
            self.spare = old;
        }
        self.generation = next_generation();
    }
    /// Vanilla's `runPartialUpdate`: what sections that opened now connect to
    /// (one that closed adds nothing).
    fn propagate_changes(&mut self) {
        // A section that arrived above the graph's clamped top (tall columns
        // still streaming in when the search snapshot was taken, e.g. an
        // amplified world after a teleport) has no cell to seed from, and
        // `contains_bit` would judge it by the sky flag alone: until a fresh
        // search lands, keep every section rather than hide that geometry.
        let stale_clamp = self.graph.as_ref().is_some_and(|graph| {
            !graph.sky_reached
                && self.changed.iter().any(|&((x, y, z), _)| {
                    (x.wrapping_sub(graph.origin_x) as u32) < graph.side
                        && (z.wrapping_sub(graph.origin_z) as u32) < graph.side
                        && y >= graph.y0 + graph.height
                        && (0..=graph.sections).contains(&y)
                })
        });
        if stale_clamp && let Some(graph) = self.graph.take() {
            self.spare = graph;
            self.generation = next_generation();
            self.changed.clear();
            return;
        }
        let Some(graph) = &mut self.graph else {
            self.changed.clear();
            return;
        };
        if self.changed.is_empty() {
            return;
        }
        self.scratch.queue.clear();
        for (key, opened) in self.changed.drain(..) {
            if opened
                && let Some(node) = graph.node(key)
                && graph.is_reached(node.index as usize)
            {
                self.scratch.queue.push_back(node);
            }
        }
        if self.scratch.queue.is_empty() {
            return;
        }
        let columns = &self.columns;
        if graph.propagate(&mut self.scratch.queue, |key| columns.get(key)) {
            self.generation = next_generation();
        }
    }
    /// Wait for the running search: tests, and A/B timing of the old
    /// blocking search.
    #[cfg(test)]
    pub(super) fn settle(&mut self, camera: DVec3, radius: i32) {
        self.urgent = true;
        self.update(camera, radius);
        self.collect(true);
        self.propagate_changes();
    }
}

#[cfg(test)]
mod tests;
