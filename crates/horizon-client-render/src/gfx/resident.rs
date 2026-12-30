//! Resident sections, stored densely and grouped by chunk column for the
//! per-frame culling walk: a column whose box misses the frustum or lies past
//! the render distance rejects all of its sections with one test, and the
//! sections that remain are reached by index rather than by hashing keys.
use super::{AabbBatch, Cull, Frustum, SectionKey};
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::streaming::in_view_distance;
use glam::{DVec3, Vec3};
use horizon_simd::prefetch::prefetch_read;

/// How many visits ahead the frame's loops ask for a section (`Resident::prefetch`).
pub(super) const PREFETCH_AHEAD: usize = 8;

/// Hot column culling metadata, packed 4 per 64-byte cache line so `walk` rejects
/// out-of-range and out-of-frustum columns without touching per-column section lists.
#[derive(Clone, Copy)]
struct ColumnHeader {
    x: i32,
    z: i32,
    /// The lowest and highest section y of the column's resident sections.
    low: i32,
    high: i32,
}

/// One chunk column's resident section lists and pre-resolved tight bounds.
struct Column {
    /// Section y (from the world's bottom) and slot, in no particular order.
    sections: Vec<(i32, u32)>,
    /// Resolved local bounds parallel to `sections` (`None` stored as `[0, 16]`).
    section_bounds: Vec<[Vec3; 2]>,
    /// Those of `sections` that are marked (`Resident::insert_marked`), in no
    /// particular order.
    marked: Vec<(i32, u32)>,
    /// Resolved local bounds parallel to `marked`.
    marked_bounds: Vec<[Vec3; 2]>,
}

#[inline(always)]
fn resolve_bounds(bounds: Option<[Vec3; 2]>) -> [Vec3; 2] {
    bounds.unwrap_or([Vec3::ZERO, Vec3::splat(16.0)])
}

impl Column {
    fn bounds(&self) -> (i32, i32) {
        let mut iter = self.sections.iter().map(|s| s.0);
        let Some(first) = iter.next() else {
            return (0, 0);
        };
        iter.fold((first, first), |(lo, hi), y| (lo.min(y), hi.max(y)))
    }
}

/// Values of type `T` per section key, in a dense list with stable keys and
/// slots that move only when a section is removed.
pub struct Resident<T> {
    /// The minimum Y of section index 0 (the level's column).
    min_y: i32,
    items: Vec<(SectionKey, T)>,
    bounds: Vec<Option<[Vec3; 2]>>,
    /// Per slot, whether the section is marked: within the render distance,
    /// `walk` lists only those when `marked_only_near`.
    marked: Vec<bool>,
    slots: FxHashMap<SectionKey, u32>,
    column_headers: Vec<ColumnHeader>,
    /// One bit per column: whether `columns[ci].marked` is non-empty, checked
    /// in L1 before touching `columns` or testing the frustum on GPU-culled frames.
    column_marked_bits: Vec<u64>,
    columns: Vec<Column>,
    column_index: FxHashMap<(i32, i32), u32>,
    /// Calls that removed sections so far: a user that keeps its own per-section state
    /// (the ray scene) sees from it whether any went.
    removals: u64,
    flight: Flight,
    /// Sections added or replaced so far: the same for a new mesh in a resident slot.
    insertions: u64,
}

impl<T> Default for Resident<T> {
    fn default() -> Self {
        Self {
            min_y: crate::chunk::MIN_Y,
            items: Vec::new(),
            bounds: Vec::new(),
            marked: Vec::new(),
            slots: FxHashMap::default(),
            column_headers: Vec::new(),
            column_marked_bits: Vec::new(),
            columns: Vec::new(),
            column_index: FxHashMap::default(),
            removals: 0,
            flight: Flight::default(),
            insertions: 0,
        }
    }
}

impl<T> Resident<T> {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    /// Heap bytes of its own lists and maps, not counting what a `T` points
    /// to (`horizon-ctl memory`). A hash map entry costs its pair and a
    /// control byte.
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.flight.candidates.capacity() * size_of::<Visible>()
            + self.flight.edges.capacity() * size_of::<u32>()
            + self.flight.pending.capacity() * size_of::<u32>()
            + self.items.capacity() * size_of::<(SectionKey, T)>()
            + self.bounds.capacity() * size_of::<Option<[Vec3; 2]>>()
            + self.marked.capacity() * size_of::<bool>()
            + self.slots.capacity() * (size_of::<(SectionKey, u32)>() + 1)
            + self.column_headers.capacity() * size_of::<ColumnHeader>()
            + self.column_marked_bits.capacity() * size_of::<u64>()
            + self.columns.capacity() * size_of::<Column>()
            + self
                .columns
                .iter()
                .map(|c| {
                    (c.sections.capacity() + c.marked.capacity()) * size_of::<(i32, u32)>()
                        + (c.section_bounds.capacity() + c.marked_bounds.capacity())
                            * size_of::<[Vec3; 2]>()
                })
                .sum::<usize>()
            + self.column_index.capacity() * (size_of::<((i32, i32), u32)>() + 1)
    }
    pub fn contains(&self, key: SectionKey) -> bool {
        self.slots.contains_key(&key)
    }
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.items.iter().map(|(_, v)| v)
    }
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.items.iter_mut().map(|(_, v)| v)
    }
    /// Every section's key, value and bounds.
    pub fn iter(&self) -> impl Iterator<Item = (SectionKey, &T, Option<[Vec3; 2]>)> {
        let items = self.items.iter().zip(&self.bounds);
        items.map(|((key, value), bounds)| (*key, value, *bounds))
    }
    /// Every section's key, value and bounds.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (SectionKey, &mut T, Option<[Vec3; 2]>)> {
        let items = self.items.iter_mut().zip(&self.bounds);
        items.map(|((key, value), bounds)| (*key, value, *bounds))
    }
    /// Whether the section at `key` is marked (`insert_marked`).
    #[cfg(any(test, debug_assertions))]
    pub fn is_marked(&self, key: SectionKey) -> bool {
        self.slots
            .get(&key)
            .is_some_and(|&slot| self.marked[slot as usize])
    }
    /// `key`'s value, when it is resident.
    pub fn find(&self, key: SectionKey) -> Option<&T> {
        self.slots.get(&key).map(|&slot| self.get(slot))
    }
    pub fn find_mut(&mut self, key: SectionKey) -> Option<&mut T> {
        let slot = *self.slots.get(&key)?;
        Some(self.get_mut(slot))
    }
    /// Asks the CPU to start loading the section in `slot` and its bounds. The frame's loops
    /// visit sections in distance order, which is random in storage: asking a few visits
    /// ahead overlaps the cache misses instead of taking them one after another.
    #[inline]
    pub fn prefetch(&self, slot: u32) {
        if let Some(item) = self.items.get(slot as usize) {
            prefetch_read(item);
        }
        if let Some(bounds) = self.bounds.get(slot as usize) {
            prefetch_read(bounds);
        }
    }
    /// The section in `slot` (`Visible::slot`).
    pub fn get(&self, slot: u32) -> &T {
        &self.items[slot as usize].1
    }
    pub fn get_mut(&mut self, slot: u32) -> &mut T {
        &mut self.items[slot as usize].1
    }
    /// Padded mesh bounds of the section in `slot`, relative to its origin.
    pub fn bounds(&self, slot: u32) -> Option<[Vec3; 2]> {
        self.bounds[slot as usize]
    }
    /// Sections from now on count from `min_y` (a level of another column).
    pub fn set_min_y(&mut self, min_y: i32) {
        self.flight.region = None;
        self.min_y = min_y;
    }
    /// The minimum Y of section index 0.
    pub fn min_y(&self) -> i32 {
        self.min_y
    }
    /// Changes whenever sections were removed (`remove`, `remove_columns`, `clear`).
    pub fn removals(&self) -> u64 {
        self.removals
    }
    /// Changes whenever a section was added or replaced (`insert_marked`).
    pub fn insertions(&self) -> u64 {
        self.insertions
    }
    pub fn clear(&mut self) {
        self.flight.region = None;
        self.removals += 1;
        self.items.clear();
        self.bounds.clear();
        self.marked.clear();
        self.slots.clear();
        self.column_headers.clear();
        self.column_marked_bits.clear();
        self.columns.clear();
        self.column_index.clear();
    }
    /// Gives back the capacity the lists and maps grew to but no longer use
    /// (`clear_sections`): a world close or section reload leaves the store
    /// holding the peak view's room otherwise, counted by `heap_bytes`.
    pub fn shrink_to_fit(&mut self) {
        self.flight = Flight::default();
        self.items.shrink_to_fit();
        self.bounds.shrink_to_fit();
        self.marked.shrink_to_fit();
        self.slots.shrink_to_fit();
        self.column_headers.shrink_to_fit();
        self.column_marked_bits.shrink_to_fit();
        self.columns.shrink_to_fit();
        for column in &mut self.columns {
            column.sections.shrink_to_fit();
            column.section_bounds.shrink_to_fit();
            column.marked.shrink_to_fit();
            column.marked_bounds.shrink_to_fit();
        }
        self.column_index.shrink_to_fit();
    }
    #[inline(always)]
    fn column_has_marked(&self, ci: usize) -> bool {
        (self.column_marked_bits[ci >> 6] >> (ci & 63)) & 1 != 0
    }
    #[inline(always)]
    fn set_column_marked_bit(&mut self, ci: usize, has: bool) {
        let word = ci >> 6;
        let bit = 1u64 << (ci & 63);
        if has {
            self.column_marked_bits[word] |= bit;
        } else {
            self.column_marked_bits[word] &= !bit;
        }
    }
    /// Adds or replaces `key`'s value with default 16x16x16 bounds.
    #[cfg(test)]
    pub fn insert(&mut self, key: SectionKey, value: T) {
        self.insert_with_bounds(key, value, None);
    }
    /// Adds or replaces `key`'s value with optional tight geometry bounds, unmarked.
    #[cfg(test)]
    pub fn insert_with_bounds(&mut self, key: SectionKey, value: T, bounds: Option<[Vec3; 2]>) {
        self.insert_marked(key, value, bounds, false);
    }
    /// Adds or replaces `key`'s value with optional tight geometry bounds, and
    /// whether it is marked: `walk` with `marked_only_near` lists the sections
    /// within the render distance that are.
    pub fn insert_marked(
        &mut self,
        key: SectionKey,
        value: T,
        bounds: Option<[Vec3; 2]>,
        marked: bool,
    ) {
        self.insertions += 1;
        let resolved = resolve_bounds(bounds);
        if let Some(&slot) = self.slots.get(&key) {
            let old_bounds = self.bounds[slot as usize];
            self.items[slot as usize].1 = value;
            self.bounds[slot as usize] = bounds;
            let c = self.column_index[&(key.0, key.2)] as usize;
            let col = &mut self.columns[c];
            let at = col
                .sections
                .iter()
                .position(|s| s.1 == slot)
                .expect("section in its column");
            col.section_bounds[at] = resolved;
            if self.marked[slot as usize] == marked {
                if marked {
                    let mat = col
                        .marked
                        .iter()
                        .position(|s| s.1 == slot)
                        .expect("marked section in its column's list");
                    col.marked_bounds[mat] = resolved;
                }
            } else {
                self.mark_slot(slot, marked);
            }
            // A replaced section's different bounds can change its fringe edge
            // and whether the cached walk lists it, whatever its mark became:
            // drop the old candidate and let the next walk re-admit it with the
            // new bounds.
            if old_bounds != bounds {
                if let Some(edge) = self.flight.edges.get_mut(slot as usize) {
                    *edge = NONE;
                }
                self.flight_note_slot(slot);
            }
            return;
        }
        let slot = self.items.len() as u32;
        self.items.push((key, value));
        self.bounds.push(bounds);
        self.marked.push(marked);
        self.slots.insert(key, slot);
        let c = match self.column_index.get(&(key.0, key.2)) {
            Some(&c) => c as usize,
            None => {
                let c = self.columns.len();
                self.column_index.insert((key.0, key.2), c as u32);
                self.column_headers.push(ColumnHeader {
                    x: key.0,
                    z: key.2,
                    low: key.1,
                    high: key.1,
                });
                if c >> 6 >= self.column_marked_bits.len() {
                    self.column_marked_bits.push(0);
                }
                self.set_column_marked_bit(c, false);
                self.columns.push(Column {
                    sections: Vec::new(),
                    section_bounds: Vec::new(),
                    marked: Vec::new(),
                    marked_bounds: Vec::new(),
                });
                c
            }
        };
        let column = &mut self.columns[c];
        column.sections.push((key.1, slot));
        column.section_bounds.push(resolved);
        if marked {
            column.marked.push((key.1, slot));
            column.marked_bounds.push(resolved);
            self.set_column_marked_bit(c, true);
        }
        let header = &mut self.column_headers[c];
        header.low = header.low.min(key.1);
        header.high = header.high.max(key.1);
        self.flight_note_slot(slot);
    }
    /// The cached walk's candidates may need `slot`: a section that appeared,
    /// was replaced with different bounds, or was marked, while the cache stays
    /// valid. A section already listed keeps its fringe edge (re-tested with
    /// the current bounds); a marked-only walk skips unmarked sections here.
    fn flight_note_slot(&mut self, slot: u32) {
        let Some(key) = self.flight.key.as_ref() else {
            return;
        };
        if self.flight.region.is_none() || (key.marked_only_near && !self.marked[slot as usize]) {
            return;
        }
        if matches!(self.flight.edges.get(slot as usize), Some(&edge) if edge != NONE) {
            return;
        }
        self.flight.pending.push(slot);
    }
    /// Marks or unmarks the section at `key`, if it is resident.
    pub fn set_marked(&mut self, key: SectionKey, marked: bool) {
        if let Some(&slot) = self.slots.get(&key) {
            self.mark_slot(slot, marked);
        }
    }
    /// Marks or unmarks the section in `slot`, in its column's list too.
    fn mark_slot(&mut self, slot: u32, marked: bool) {
        let was = std::mem::replace(&mut self.marked[slot as usize], marked);
        if was == marked {
            return;
        }
        if self.flight.region.is_some()
            && self.flight.key.as_ref().is_some_and(|k| k.marked_only_near)
        {
            if !marked && let Some(edge) = self.flight.edges.get_mut(slot as usize) {
                *edge = NONE;
            }
            self.flight.pending.push(slot);
        }
        let (x, y, z) = self.items[slot as usize].0;
        let c = self.column_index[&(x, z)] as usize;
        let resolved = resolve_bounds(self.bounds[slot as usize]);
        let column = &mut self.columns[c];
        if marked {
            column.marked.push((y, slot));
            column.marked_bounds.push(resolved);
            self.set_column_marked_bit(c, true);
        } else {
            let at = column
                .marked
                .iter()
                .position(|s| s.1 == slot)
                .expect("marked section in its column's list");
            column.marked.swap_remove(at);
            column.marked_bounds.swap_remove(at);
            if column.marked.is_empty() {
                self.set_column_marked_bit(c, false);
            }
        }
    }
    /// Removes every section of the `gone` columns, the others keeping their order and
    /// marks: one pass over the store, where `remove` moves a slot and looks its column
    /// up for each.
    pub fn remove_columns(&mut self, gone: &FxHashSet<(i32, i32)>) -> Vec<T> {
        self.flight.region = None;
        self.removals += 1;
        // Every column (a far teleport): emptied, without a lookup per section.
        if self
            .column_headers
            .iter()
            .all(|h| gone.contains(&(h.x, h.z)))
        {
            self.bounds.clear();
            self.marked.clear();
            self.slots.clear();
            self.column_headers.clear();
            self.column_marked_bits.clear();
            self.columns.clear();
            self.column_index.clear();
            return std::mem::take(&mut self.items)
                .into_iter()
                .map(|(_, value)| value)
                .collect();
        }
        let items = std::mem::take(&mut self.items);
        let bounds = std::mem::take(&mut self.bounds);
        let marked = std::mem::take(&mut self.marked);
        self.slots.clear();
        self.column_headers.clear();
        self.column_marked_bits.clear();
        self.columns.clear();
        self.column_index.clear();
        let mut removed = Vec::new();
        for (((key, value), bounds), marked) in items.into_iter().zip(bounds).zip(marked) {
            if gone.contains(&(key.0, key.2)) {
                removed.push(value);
            } else {
                self.insert_marked(key, value, bounds, marked);
            }
        }
        removed
    }
    /// Reserve room for the meshes leaving together without guessing how
    /// many of each column's sections have any geometry.
    pub(super) fn count_in_columns(&self, columns: &[(i32, i32)]) -> usize {
        columns
            .iter()
            .filter_map(|column| self.column_index.get(column))
            .map(|&c| self.columns[c as usize].sections.len())
            .sum::<usize>()
            .min(self.len())
    }

    /// One strip of the view left as the camera crossed a chunk boundary.
    /// Drop each outgoing column's lists once, keeping the same slot moves and
    /// release order as removing the sections from the bottom up.
    pub(super) fn remove_column(&mut self, (x, z): (i32, i32), rows: i32, out: &mut Vec<T>) {
        let Some(&c) = self.column_index.get(&(x, z)) else {
            return;
        };
        let c = c as usize;
        let header = self.column_headers[c];
        if header.low < 0 || header.high >= rows {
            // The caller only removes sections in the level's build height.
            for y in 0..rows {
                out.extend(self.remove((x, y, z)));
            }
            return;
        }
        let mut column = self.take_column(c);
        self.flight.region = None;
        self.removals += column.sections.len() as u64;
        // The large mesh records are scattered across the resident view.
        for &(_, slot) in &column.sections {
            self.prefetch(slot);
        }
        column.sections.sort_unstable_by_key(|s| s.0);
        for (y, _) in column.sections {
            // An earlier swap may have moved this section within the column.
            let slot = self.slots.remove(&(x, y, z)).expect("resident section");
            out.push(self.take_slot(slot, Some((x, z))));
        }
    }

    fn take_column(&mut self, c: usize) -> Column {
        let last = self.columns.len() - 1;
        let header = self.column_headers.swap_remove(c);
        self.column_index.remove(&(header.x, header.z));
        let column = self.columns.swap_remove(c);
        let last_marked = self.column_has_marked(last);
        self.set_column_marked_bit(c, last_marked);
        self.set_column_marked_bit(last, false);
        if let Some(moved) = self.column_headers.get(c) {
            self.column_index.insert((moved.x, moved.z), c as u32);
        }
        column
    }

    pub fn remove(&mut self, key: SectionKey) -> Option<T> {
        let slot = self.slots.remove(&key)?;
        self.flight.region = None;
        self.removals += 1;
        self.mark_slot(slot, false);
        let c = self.column_index[&(key.0, key.2)] as usize;
        let column = &mut self.columns[c];
        let at = column
            .sections
            .iter()
            .position(|s| s.1 == slot)
            .expect("section in its column");
        column.sections.swap_remove(at);
        column.section_bounds.swap_remove(at);
        if column.sections.is_empty() {
            self.take_column(c);
        } else {
            let header = &mut self.column_headers[c];
            if key.1 == header.low || key.1 == header.high {
                let (lo, hi) = column.bounds();
                header.low = lo;
                header.high = hi;
            }
        }
        Some(self.take_slot(slot, None))
    }

    fn take_slot(&mut self, slot: u32, detached: Option<(i32, i32)>) -> T {
        let _ = self.bounds.swap_remove(slot as usize);
        let _ = self.marked.swap_remove(slot as usize);
        let (_, value) = self.items.swap_remove(slot as usize);
        // The last item now sits in `slot`: point its key and column, and its
        // column's marked list if it is marked, at it.
        if let Some(&(moved, _)) = self.items.get(slot as usize) {
            let last = self.items.len() as u32;
            *self.slots.get_mut(&moved).expect("resident section") = slot;
            if detached == Some((moved.0, moved.2)) {
                return value;
            }
            let column = &mut self.columns[self.column_index[&(moved.0, moved.2)] as usize];
            let entry = column
                .sections
                .iter_mut()
                .find(|s| s.1 == last)
                .expect("moved section in its column");
            entry.1 = slot;
            if self.marked[slot as usize] {
                let entry = column
                    .marked
                    .iter_mut()
                    .find(|s| s.1 == last)
                    .expect("moved marked section in its column's list");
                entry.1 = slot;
            }
        }
        value
    }
}

/// For a moving camera with unchanged viewing direction, classify the sections once
/// for a small volume of camera positions. Retest the fringe exactly, not an expanded
/// frustum: drawing even one extra section can change the translucency schedule.
/// `key` survives a changed world: `region` is `None` until the next frame with the
/// same key rebuilds the candidates at once, without an uncached frame first.
#[derive(Default)]
struct Flight {
    key: Option<FlightKey>,
    region: Option<[DVec3; 2]>,
    candidates: Vec<Visible>,
    /// For each slot: the column to retest, ALWAYS for the interior, or NONE
    /// when the cached walk does not list it.
    edges: Vec<u32>,
    /// Slots inserted, replaced or re-marked since the candidates were built;
    /// the next cached walk admits or drops each without rebuilding the rest.
    pending: Vec<u32>,
    /// Candidates were added since the last sort: the next frame sorts them.
    sort_needed: bool,
}

const ALWAYS: u32 = u32::MAX;
const NONE: u32 = ALWAYS - 1;

#[derive(PartialEq)]
struct FlightKey {
    planes: [glam::Vec4; 6],
    from: (i32, i32),
    radius: i32,
    graph: Option<u64>,
    /// GPU culling frames list only the marked sections within the render distance.
    marked_only_near: bool,
}

impl<T> Resident<T> {
    /// Unwarped camera only, for the ordinary walk and the marked-only one GPU
    /// culling frames take. The key tracks the graph whose `contains` is `reachable`
    /// and the marked-only choice; a change to slots, columns, bounds, marks or
    /// `min_y` drops the region's candidates but keeps the key, so the next frame
    /// with the same key rebuilds them at once instead of walking uncached first.
    pub(super) fn walk_camera(
        &mut self,
        camera: DVec3,
        radius: i32,
        view: &Frustum,
        graph: Option<u64>,
        reachable: impl Fn(SectionKey) -> bool,
        marked_only_near: bool,
        out: &mut Vec<Visible>,
    ) {
        debug_assert!(view.warp.is_none() && out.is_empty());
        let key = FlightKey {
            planes: view.planes(),
            from: camera_column(camera),
            radius,
            graph,
            marked_only_near,
        };
        // A camera that is turning changes the key every frame: use the ordinary walk.
        // Only build candidates once two consecutive frames share the same key.
        if self.flight.key.as_ref() != Some(&key) || !camera.is_finite() {
            self.flight.key = Some(key);
            self.flight.region = None;
            return self.walk(
                camera,
                radius,
                view,
                reachable,
                |_, _| false,
                marked_only_near,
                out,
            );
        }
        let marked_bits = &self.column_marked_bits;
        let flight = &mut self.flight;
        let fresh = !flight
            .region
            .is_some_and(|[lo, hi]| camera.cmpge(lo).all() && camera.cmple(hi).all());
        let min_y = self.min_y;
        if fresh {
            // For any camera in [lo, hi], origins lie between those evaluated at
            // hi and lo respectively, including the exact f64 -> f32 rounding.
            let lo = camera - DVec3::splat(2.0);
            let hi = camera + DVec3::splat(2.0);
            flight.region = Some([lo, hi]);
            flight.candidates.clear();
            flight.pending.clear();
            flight.sort_needed = false;
            flight.edges.clear();
            flight.edges.resize(self.items.len(), NONE);

            const COL_BATCH: usize = 128;
            let end = Vec3::splat(16.0);
            let mut c_ci = [0usize; COL_BATCH];
            let mut b_min_x = [0.0f32; COL_BATCH];
            let mut b_min_y = [0.0f32; COL_BATCH];
            let mut b_min_z = [0.0f32; COL_BATCH];
            let mut b_max_x = [0.0f32; COL_BATCH];
            let mut b_max_y = [0.0f32; COL_BATCH];
            let mut b_max_z = [0.0f32; COL_BATCH];
            let mut count = 0usize;

            let total_cols = self.column_headers.len();
            let mut ci = 0;
            let mut marked_end = if marked_only_near { 0 } else { total_cols };
            loop {
                // Seek runs of set bits before touching their column headers.
                // Keep the sequential walk for ordinary frames and dense runs.
                while ci >= marked_end && ci < total_cols {
                    let shift = ci & 63;
                    let bits = marked_bits[ci >> 6] >> shift;
                    if bits == 0 {
                        ci += 64 - shift;
                    } else {
                        let skip = bits.trailing_zeros();
                        ci += skip as usize;
                        marked_end = ci + (bits >> skip).trailing_ones() as usize;
                    }
                }
                let header = self.column_headers.get(ci);
                if let Some(h) = header
                    && in_view_distance(key.from, radius, h.x, h.z)
                {
                    let bottom = (h.x, h.low, h.z);
                    let top = (h.x, h.high, h.z);
                    let outer_min = origin(bottom, min_y, hi).as_vec3();
                    let outer_max = origin(top, min_y, lo).as_vec3() + end;
                    c_ci[count] = ci;
                    b_min_x[count] = outer_min.x;
                    b_min_y[count] = outer_min.y;
                    b_min_z[count] = outer_min.z;
                    b_max_x[count] = outer_max.x;
                    b_max_y[count] = outer_max.y;
                    b_max_z[count] = outer_max.z;
                    count += 1;
                }
                // A skipped tail can leave a partial batch to flush.
                if count == COL_BATCH || (header.is_none() && count > 0) {
                    let batch = AabbBatch {
                        min_x: &b_min_x[..count],
                        min_y: &b_min_y[..count],
                        min_z: &b_min_z[..count],
                        max_x: &b_max_x[..count],
                        max_y: &b_max_y[..count],
                        max_z: &b_max_z[..count],
                    };
                    let mut masks = [0u64; COL_BATCH / 64];
                    view.intersects_batch_soa_masks(&batch, &mut masks);
                    for (w_idx, &word) in masks[..count.div_ceil(64)].iter().enumerate() {
                        let mut m = word;
                        while m != 0 {
                            let bit = m.trailing_zeros() as usize;
                            m &= m - 1;
                            let idx = w_idx * 64 + bit;
                            let ci = c_ci[idx];
                            let h = self.column_headers[ci];
                            let outer_min = Vec3::new(b_min_x[idx], b_min_y[idx], b_min_z[idx]);
                            let outer_max = Vec3::new(b_max_x[idx], b_max_y[idx], b_max_z[idx]);
                            let full = view.contains(outer_min, outer_max);
                            // Column intersection for *every* camera, and containment for
                            // *some* camera (conservative), by the common inner box.
                            let bottom = (h.x, h.low, h.z);
                            let top = (h.x, h.high, h.z);
                            let inner_min = origin(bottom, min_y, lo).as_vec3();
                            let inner_max = origin(top, min_y, hi).as_vec3() + end;
                            let overlap = full || view.intersects(inner_min, inner_max);
                            let can_contain = full || view.contains(inner_min, inner_max);
                            let col = &self.columns[ci];
                            let (sections, bounds) = if marked_only_near {
                                (&col.marked, &col.marked_bounds)
                            } else {
                                (&col.sections, &col.section_bounds)
                            };
                            for (&(y, slot), &[bmin, bmax]) in sections.iter().zip(bounds) {
                                let k = (h.x, y, h.z);
                                if !reachable(k) {
                                    continue;
                                }
                                let mut edge = ALWAYS;
                                if !full {
                                    let low = origin(k, min_y, hi).as_vec3();
                                    let high = origin(k, min_y, lo).as_vec3();
                                    // A contained column bypasses individual bounds in walk_unsorted,
                                    // so don't reject a section when this could still happen.
                                    if !can_contain && !view.intersects(low + bmin, high + bmax) {
                                        continue;
                                    }
                                    let common_min = high + bmin;
                                    let common_max = low + bmax;
                                    if !(overlap
                                        && common_min.cmple(common_max).all()
                                        && view.intersects(common_min, common_max))
                                    {
                                        edge = ci as u32;
                                    }
                                }
                                flight.edges[slot as usize] = edge;
                                flight.candidates.push(Visible {
                                    key: k,
                                    slot,
                                    distance: 0,
                                    origin: [0.0; 3],
                                });
                            }
                        }
                    }
                    count = 0;
                }
                if header.is_none() {
                    break;
                }
                ci += 1;
            }
        } else if !flight.pending.is_empty() {
            let [lo, hi] = flight.region.expect("cached flight has a region");
            let Flight {
                candidates,
                edges,
                pending,
                sort_needed,
                ..
            } = flight;
            if edges.len() < self.items.len() {
                edges.resize(self.items.len(), NONE);
            }
            // Drop candidates that left the marked set; they are re-admitted
            // below if they qualify again.
            candidates.retain(|v| edges[v.slot as usize] != NONE);
            let end = Vec3::splat(16.0);
            let mut added = false;
            for &slot in pending.iter() {
                let Some(&(k, _)) = self.items.get(slot as usize) else {
                    continue;
                };
                if edges[slot as usize] != NONE {
                    continue;
                }
                if marked_only_near && !self.marked[slot as usize] {
                    continue;
                }
                if !in_view_distance(key.from, radius, k.0, k.2) || !reachable(k) {
                    continue;
                }
                let Some(&ci) = self.column_index.get(&(k.0, k.2)) else {
                    continue;
                };
                let ci = ci as usize;
                let h = self.column_headers[ci];
                let bounds = resolve_bounds(self.bounds[slot as usize]);
                let bottom = (h.x, h.low, h.z);
                let top = (h.x, h.high, h.z);
                let outer_min = origin(bottom, min_y, hi).as_vec3();
                let outer_max = origin(top, min_y, lo).as_vec3() + end;
                let full = view.contains(outer_min, outer_max);
                let inner_min = origin(bottom, min_y, lo).as_vec3();
                let inner_max = origin(top, min_y, hi).as_vec3() + end;
                let overlap = full || view.intersects(inner_min, inner_max);
                let can_contain = full || view.contains(inner_min, inner_max);
                let low = origin(k, min_y, hi).as_vec3();
                let high = origin(k, min_y, lo).as_vec3();
                if !full && !can_contain && !view.intersects(low + bounds[0], high + bounds[1]) {
                    continue;
                }
                let mut edge = ALWAYS;
                if !full {
                    let common_min = high + bounds[0];
                    let common_max = low + bounds[1];
                    if !(overlap
                        && common_min.cmple(common_max).all()
                        && view.intersects(common_min, common_max))
                    {
                        edge = ci as u32;
                    }
                }
                edges[slot as usize] = edge;
                candidates.push(Visible {
                    key: k,
                    slot,
                    distance: 0,
                    origin: [0.0; 3],
                });
                added = true;
            }
            pending.clear();
            if added {
                *sort_needed = true;
            }
        }
        for v in &mut flight.candidates {
            let p = origin(v.key, min_y, camera);
            v.origin = p.as_vec3().to_array();
            let d = p + DVec3::splat(8.0);
            // Same addition order as walk_unsorted (XZ first), including ties.
            v.distance = ((d.x * d.x + d.z * d.z) + d.y * d.y).to_bits();
        }
        let sort = fresh || flight.sort_needed;
        flight.sort_needed = false;
        let list = &mut flight.candidates;
        if sort || !reorder_nearby(list) {
            sort_visible(list);
        }
        out.reserve(list.len());
        for (i, &v) in list.iter().enumerate() {
            if let Some(next) = list.get(i + PREFETCH_AHEAD)
                && !matches!(flight.edges[next.slot as usize], ALWAYS | NONE)
            {
                prefetch_read(&self.bounds[next.slot as usize]);
            }
            let edge = flight.edges[v.slot as usize];
            if edge == NONE {
                continue;
            }
            if edge != ALWAYS {
                let h = self.column_headers[edge as usize];
                let min = origin((h.x, h.low, h.z), min_y, camera).as_vec3();
                let max = origin((h.x, h.high, h.z), min_y, camera).as_vec3() + Vec3::splat(16.0);
                if !view.intersects(min, max) {
                    continue;
                }
                let [bmin, bmax] = resolve_bounds(self.bounds[v.slot as usize]);
                let p = Vec3::from(v.origin);
                if !view.contains(min, max) && !view.intersects(p + bmin, p + bmax) {
                    continue;
                }
            }
            out.push(v);
        }
    }
}

/// An almost-sorted list costs one linear pass. Bound the number of shifts
/// before falling back to the full sort for a large step or a very dense scene.
fn reorder_nearby(list: &mut [Visible]) -> bool {
    let mut budget = list.len();
    for i in 1..list.len() {
        let v = list[i];
        let mut j = i;
        while j > 0 {
            let prev = list[j - 1];
            if prev.distance < v.distance || (prev.distance == v.distance && prev.key <= v.key) {
                break;
            }
            if budget == 0 {
                list[j] = v;
                return false;
            }
            budget -= 1;
            list[j] = prev;
            j -= 1;
        }
        if i != j {
            list[j] = v;
        }
    }
    true
}

/// A section in view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Visible {
    /// What its list sorts by, as an integer: its centre's squared distance
    /// from the camera, as bits (non-negative floats order like their bits).
    /// In a shader pack's shadow list (`Renderer::shadow_visible`), its place
    /// in the light's order instead (`external::sort_shadow_sections`).
    pub distance: u64,
    pub key: SectionKey,
    pub slot: u32,
    /// Its camera-relative origin.
    pub origin: [f32; 3],
}

/// The camera-relative origin of the section at `key`.
pub(super) fn origin(key: SectionKey, min_y: i32, camera: DVec3) -> DVec3 {
    DVec3::new(
        f64::from(key.0 * 16),
        f64::from(min_y + key.1 * 16),
        f64::from(key.2 * 16),
    ) - camera
}

/// The camera's chunk column.
pub(super) fn camera_column(camera: DVec3) -> (i32, i32) {
    (
        (camera.x.floor() as i32) >> 4,
        (camera.z.floor() as i32) >> 4,
    )
}

/// The world AABB (min, max) of a section from its origin and optional tight bounds.
#[cfg(test)]
#[inline]
fn section_box(min: Vec3, bounds: Option<[Vec3; 2]>) -> (Vec3, Vec3) {
    match bounds {
        Some([bmin, bmax]) => (min + bmin, min + bmax),
        None => (min, min + Vec3::splat(16.0)),
    }
}

/// Number of precomputed section-Y offsets kept on the stack per `walk`.
/// Covers all standard Overworld/Nether/End section indices (`0..24`).
const Y_TABLE_LEN: usize = 32;

#[inline(always)]
fn column_oy_f32(y: i32, min_y: i32, cam_y: f64, table: &[f32; Y_TABLE_LEN]) -> f32 {
    if (0..Y_TABLE_LEN as i32).contains(&y) {
        table[y as usize]
    } else {
        (f64::from(min_y + y * 16) - cam_y) as f32
    }
}

#[inline(always)]
fn section_oy(
    y: i32,
    min_y: i32,
    cam_y: f64,
    y_oy_f32: &[f32; Y_TABLE_LEN],
    y_dy8_sq: &[f64; Y_TABLE_LEN],
) -> (f32, f64) {
    if (0..Y_TABLE_LEN as i32).contains(&y) {
        let i = y as usize;
        (y_oy_f32[i], y_dy8_sq[i])
    } else {
        let oy = f64::from(min_y + y * 16) - cam_y;
        let dy8 = oy + 8.0;
        (oy as f32, dy8 * dy8)
    }
}

/// In-place 2048-bucket American Flag Sort on a squared distance's bits followed by
/// L1-resident comparison sorts per bucket, preserving exact `(distance, key)` order.
///
/// `256.0_f64.to_bits() >> 45 == 131_968` (16 blocks = 1 chunk); 2048 bins span
/// 16 powers of two in squared distance (`[16, 4096]` blocks = RD 1..256), with
/// 256 bins across the outer half of any render distance so each bucket stays tiny.
const SORT_BUCKETS: usize = 2048;
const BUCKET_BASE: u64 = 131_968;

#[inline(always)]
fn distance_bucket(bits: u64) -> usize {
    (bits >> 45)
        .saturating_sub(BUCKET_BASE)
        .min((SORT_BUCKETS - 1) as u64) as usize
}

#[inline]
fn sort_visible(out: &mut [Visible]) {
    sort_by_distance(out, |v| v.distance, |v| v.key);
}

/// Sorts `out` by `(distance, key)`: a section list's order, and far terrain's.
#[inline]
pub(super) fn sort_by_distance<T, K: Ord>(
    out: &mut [T],
    distance: impl Fn(&T) -> u64,
    key: impl Fn(&T) -> K,
) {
    let order = |a: &T, b: &T| {
        distance(a)
            .cmp(&distance(b))
            .then_with(|| key(a).cmp(&key(b)))
    };
    if out.len() <= 1 {
        return;
    }
    if out.len() < 256 || out.len() > u32::MAX as usize {
        out.sort_unstable_by(order);
        return;
    }
    let mut ends = [0u32; SORT_BUCKETS];
    for v in &*out {
        ends[distance_bucket(distance(v))] += 1;
    }
    let mut offsets = [0u32; SORT_BUCKETS];
    let mut sum = 0u32;
    for (offset, end) in offsets.iter_mut().zip(&mut ends) {
        let c = *end;
        *offset = sum;
        sum += c;
        *end = sum;
    }
    for b in 0..SORT_BUCKETS {
        let end = ends[b];
        while offsets[b] < end {
            let cur = offsets[b] as usize;
            let target = distance_bucket(distance(&out[cur]));
            if target == b {
                offsets[b] = (cur + 1) as u32;
            } else {
                let dst = offsets[target] as usize;
                offsets[target] = (dst + 1) as u32;
                out.swap(cur, dst);
            }
        }
    }
    let mut start = 0usize;
    for &end in &ends {
        let end = end as usize;
        if end - start > 1 {
            out[start..end].sort_unstable_by(order);
        }
        start = end;
    }
}

/// Whether the section at `key` is drawn: its column within the render
/// distance of the camera's (`SectionOcclusionGraph.isInViewDistance`), and
/// partly inside the frustum. `None` when it is not, else its squared centre
/// distance and origin. `Resident::visible` walks columns instead.
#[cfg(test)]
fn in_view(key: SectionKey, camera: DVec3, radius: i32, frustum: &Frustum) -> Option<(f64, Vec3)> {
    in_view_with_bounds(key, camera, radius, frustum, None)
}

/// `in_view` with optional tight bounds.
#[cfg(test)]
fn in_view_with_bounds(
    key: SectionKey,
    camera: DVec3,
    radius: i32,
    frustum: &Frustum,
    bounds: Option<[Vec3; 2]>,
) -> Option<(f64, Vec3)> {
    if !in_view_distance(camera_column(camera), radius, key.0, key.2) {
        return None;
    }
    in_frustum(key, crate::chunk::MIN_Y, camera, frustum, false, bounds)
}

/// `in_view` without the distance test; `inside`: the section's column is
/// entirely inside the frustum, so the section is too.
#[cfg(test)]
fn in_frustum(
    key: SectionKey,
    min_y: i32,
    camera: DVec3,
    frustum: &impl Cull,
    inside: bool,
    bounds: Option<[Vec3; 2]>,
) -> Option<(f64, Vec3)> {
    let origin = origin(key, min_y, camera);
    let min = origin.as_vec3();
    if !inside {
        let (bmin, bmax) = section_box(min, bounds);
        if !frustum.intersects(bmin, bmax) {
            return None;
        }
    }
    Some(((origin + DVec3::splat(8.0)).length_squared(), min))
}

impl<T> Resident<T> {
    /// Appends the sections `in_view` and `reachable` to `out`, nearest
    /// first (ties by key, so the order never depends on storage), and the
    /// sections in the frustum of columns past the render distance that
    /// `beyond` keeps (distant terrain still leaves them out; the occlusion
    /// graph never reaches them).
    ///
    /// Columns are tested first, with the same distance test (it depends
    /// only on x and z) and a box spanning their sections: every section box
    /// lies inside it and the frustum test rounds monotonically, so a column
    /// the frustum rejects holds no section it would accept, and one
    /// entirely inside holds none it would reject (its sections skip the
    /// test). `radius` is the render distance in chunks.
    pub fn visible(
        &self,
        camera: DVec3,
        radius: i32,
        frustum: &impl Cull,
        reachable: impl Fn(SectionKey) -> bool,
        beyond: impl Fn(i32, i32) -> bool,
        out: &mut Vec<Visible>,
    ) {
        self.walk(camera, radius, frustum, reachable, beyond, false, out);
    }
    /// `visible` in no particular order: for a list its caller sorts by something else (the
    /// shader pack shadow pass's, along the light).
    pub fn visible_unsorted(
        &self,
        camera: DVec3,
        radius: i32,
        frustum: &impl Cull,
        reachable: impl Fn(SectionKey) -> bool,
        beyond: impl Fn(i32, i32) -> bool,
        out: &mut Vec<Visible>,
    ) {
        self.walk_unsorted(camera, radius, frustum, reachable, beyond, false, out);
    }
    /// `visible`, less the sections within the render distance that are not
    /// marked (`insert_marked`) when `marked_only_near`, in the same order: GPU
    /// culling's frames, where the GPU draws those. A column's box spans all of
    /// its sections either way, so both decide alike on those they share.
    pub fn walk(
        &self,
        camera: DVec3,
        radius: i32,
        frustum: &impl Cull,
        reachable: impl Fn(SectionKey) -> bool,
        beyond: impl Fn(i32, i32) -> bool,
        marked_only_near: bool,
        out: &mut Vec<Visible>,
    ) {
        self.walk_unsorted(
            camera,
            radius,
            frustum,
            reachable,
            beyond,
            marked_only_near,
            out,
        );
        sort_visible(out);
    }
    /// `walk` without its sort.
    fn walk_unsorted(
        &self,
        camera: DVec3,
        radius: i32,
        frustum: &impl Cull,
        reachable: impl Fn(SectionKey) -> bool,
        beyond: impl Fn(i32, i32) -> bool,
        marked_only_near: bool,
        out: &mut Vec<Visible>,
    ) {
        let from = camera_column(camera);
        let radius_sq = i64::from(radius) * i64::from(radius);
        let tight = frustum.tight();
        let min_y = self.min_y;
        let cam_x = camera.x;
        let cam_y = camera.y;
        let cam_z = camera.z;

        // Precompute camera-relative Y offsets and (oy + 8)^2 once for y in 0..32.
        let mut y_oy_f32 = [0.0f32; Y_TABLE_LEN];
        let mut y_dy8_sq = [0.0f64; Y_TABLE_LEN];
        let min_y_i64 = i64::from(min_y);
        for (i, (oy_slot, dy8_slot)) in y_oy_f32.iter_mut().zip(&mut y_dy8_sq).enumerate() {
            let oy = (min_y_i64 + i as i64 * 16) as f64 - cam_y;
            *oy_slot = oy as f32;
            let dy8 = oy + 8.0;
            *dy8_slot = dy8 * dy8;
        }

        let total_cols = self.column_headers.len();
        if total_cols < 4 {
            let sixteen = Vec3::splat(16.0);
            for (ci, h) in self.column_headers.iter().enumerate() {
                let dx = i64::from(((h.x - from.0).abs() - 1).max(0));
                let dz = i64::from(((h.z - from.1).abs() - 1).max(0));
                let near = dx * dx + dz * dz < radius_sq;
                if near {
                    if marked_only_near && !self.column_has_marked(ci) {
                        continue;
                    }
                } else if !beyond(h.x, h.z) {
                    continue;
                }
                let ox = f64::from(h.x * 16) - cam_x;
                let oz = f64::from(h.z * 16) - cam_z;
                let min_x = ox as f32;
                let min_z = oz as f32;
                let low_oy = column_oy_f32(h.low, min_y, cam_y, &y_oy_f32);
                let high_oy = if h.high == h.low {
                    low_oy
                } else {
                    column_oy_f32(h.high, min_y, cam_y, &y_oy_f32)
                };
                let col_min = Vec3::new(min_x, low_oy, min_z);
                let col_max = Vec3::new(min_x + 16.0, high_oy + 16.0, min_z + 16.0);
                if !frustum.intersects(col_min, col_max) {
                    continue;
                }
                let inside = frustum.contains(col_min, col_max);
                let dx8 = ox + 8.0;
                let dz8 = oz + 8.0;
                let xz_sq = dx8 * dx8 + dz8 * dz8;
                let column = &self.columns[ci];
                let (list, bounds_list) = if marked_only_near && near {
                    (&column.marked, &column.marked_bounds)
                } else {
                    (&column.sections, &column.section_bounds)
                };
                if inside {
                    for &(y, slot) in list {
                        let key = (h.x, y, h.z);
                        if near && !reachable(key) {
                            continue;
                        }
                        let (oy_f32, dy8_sq) = section_oy(y, min_y, cam_y, &y_oy_f32, &y_dy8_sq);
                        out.push(Visible {
                            distance: (xz_sq + dy8_sq).to_bits(),
                            key,
                            slot,
                            origin: [min_x, oy_f32, min_z],
                        });
                    }
                } else if tight {
                    for (&(y, slot), &[bmin_off, bmax_off]) in list.iter().zip(bounds_list) {
                        let key = (h.x, y, h.z);
                        if near && !reachable(key) {
                            continue;
                        }
                        let (oy_f32, dy8_sq) = section_oy(y, min_y, cam_y, &y_oy_f32, &y_dy8_sq);
                        let min = Vec3::new(min_x, oy_f32, min_z);
                        if !frustum.intersects(min + bmin_off, min + bmax_off) {
                            continue;
                        }
                        out.push(Visible {
                            distance: (xz_sq + dy8_sq).to_bits(),
                            key,
                            slot,
                            origin: [min_x, oy_f32, min_z],
                        });
                    }
                } else {
                    for &(y, slot) in list {
                        let key = (h.x, y, h.z);
                        if near && !reachable(key) {
                            continue;
                        }
                        let (oy_f32, dy8_sq) = section_oy(y, min_y, cam_y, &y_oy_f32, &y_dy8_sq);
                        let min = Vec3::new(min_x, oy_f32, min_z);
                        if !frustum.intersects(min, min + sixteen) {
                            continue;
                        }
                        out.push(Visible {
                            distance: (xz_sq + dy8_sq).to_bits(),
                            key,
                            slot,
                            origin: [min_x, oy_f32, min_z],
                        });
                    }
                }
            }
            return;
        }

        // Batch column frustum tests in L1-resident SoA tiles of 128 columns so ~75-80% of
        // out-of-frustum columns are rejected in outer-dispatched SIMD before touching
        // per-column section lists. Partially-inside sections coalesce across surviving columns
        // into one shared 128-section batch so we never zero-fill or dispatch per column.
        const COL_BATCH: usize = 128;
        let mut c_ci = [0usize; COL_BATCH];
        let mut c_near = [false; COL_BATCH];
        let mut c_ox = [0.0f64; COL_BATCH];
        let mut c_oz = [0.0f64; COL_BATCH];
        let mut b_min_x = [0.0f32; COL_BATCH];
        let mut b_min_y = [0.0f32; COL_BATCH];
        let mut b_min_z = [0.0f32; COL_BATCH];
        let mut b_max_x = [0.0f32; COL_BATCH];
        let mut b_max_y = [0.0f32; COL_BATCH];
        let mut b_max_z = [0.0f32; COL_BATCH];
        let mut count = 0usize;

        let mut sec_batch = PendingSectionBatch::new();

        for (ci, h) in self.column_headers.iter().enumerate() {
            let dx = i64::from(((h.x - from.0).abs() - 1).max(0));
            let dz = i64::from(((h.z - from.1).abs() - 1).max(0));
            let near = dx * dx + dz * dz < radius_sq;
            let keep = if near {
                !marked_only_near || self.column_has_marked(ci)
            } else {
                beyond(h.x, h.z)
            };
            if keep {
                let ox = f64::from(h.x * 16) - cam_x;
                let oz = f64::from(h.z * 16) - cam_z;
                let min_x = ox as f32;
                let min_z = oz as f32;
                let low_oy = column_oy_f32(h.low, min_y, cam_y, &y_oy_f32);
                let high_oy = if h.high == h.low {
                    low_oy
                } else {
                    column_oy_f32(h.high, min_y, cam_y, &y_oy_f32)
                };
                c_ci[count] = ci;
                c_near[count] = near;
                c_ox[count] = ox;
                c_oz[count] = oz;
                b_min_x[count] = min_x;
                b_min_y[count] = low_oy;
                b_min_z[count] = min_z;
                b_max_x[count] = min_x + 16.0;
                b_max_y[count] = high_oy + 16.0;
                b_max_z[count] = min_z + 16.0;
                count += 1;
            }

            if count == COL_BATCH || (ci + 1 == total_cols && count > 0) {
                let col_batch = AabbBatch {
                    min_x: &b_min_x[..count],
                    min_y: &b_min_y[..count],
                    min_z: &b_min_z[..count],
                    max_x: &b_max_x[..count],
                    max_y: &b_max_y[..count],
                    max_z: &b_max_z[..count],
                };
                let mut vis_masks = [0u64; COL_BATCH / 64];
                frustum.intersects_batch_masks(&col_batch, &mut vis_masks);

                // Compact surviving columns in-place (surv <= idx strictly) and batch-test
                // full containment once for all surviving columns.
                let mut surv = 0usize;
                for (w_idx, &word) in vis_masks[..count.div_ceil(64)].iter().enumerate() {
                    let mut m = word;
                    while m != 0 {
                        let bit = m.trailing_zeros() as usize;
                        m &= m - 1;
                        let idx = w_idx * 64 + bit;
                        c_ci[surv] = c_ci[idx];
                        c_near[surv] = c_near[idx];
                        c_ox[surv] = c_ox[idx];
                        c_oz[surv] = c_oz[idx];
                        b_min_x[surv] = b_min_x[idx];
                        b_min_y[surv] = b_min_y[idx];
                        b_min_z[surv] = b_min_z[idx];
                        b_max_x[surv] = b_max_x[idx];
                        b_max_y[surv] = b_max_y[idx];
                        b_max_z[surv] = b_max_z[idx];
                        surv += 1;
                    }
                }

                if surv > 0 {
                    let mut con_masks = [0u64; COL_BATCH / 64];
                    if surv >= 4 {
                        let surv_batch = AabbBatch {
                            min_x: &b_min_x[..surv],
                            min_y: &b_min_y[..surv],
                            min_z: &b_min_z[..surv],
                            max_x: &b_max_x[..surv],
                            max_y: &b_max_y[..surv],
                            max_z: &b_max_z[..surv],
                        };
                        frustum.contains_batch_masks(&surv_batch, &mut con_masks);
                    } else {
                        for j in 0..surv {
                            let lo = Vec3::new(b_min_x[j], b_min_y[j], b_min_z[j]);
                            let hi = Vec3::new(b_max_x[j], b_max_y[j], b_max_z[j]);
                            if frustum.contains(lo, hi) {
                                con_masks[j >> 6] |= 1u64 << (j & 63);
                            }
                        }
                    }

                    for &ci in &c_ci[..surv] {
                        prefetch_read(&self.columns[ci]);
                    }
                    for j in 0..surv {
                        if let Some(&next) = c_ci[..surv].get(j + PREFETCH_AHEAD / 2) {
                            let next = &self.columns[next];
                            prefetch_read(next.sections.as_slice());
                            prefetch_read(next.section_bounds.as_slice());
                        }
                        let ci = c_ci[j];
                        let h = &self.column_headers[ci];
                        let near = c_near[j];
                        let min_x = b_min_x[j];
                        let min_z = b_min_z[j];
                        let dx8 = c_ox[j] + 8.0;
                        let dz8 = c_oz[j] + 8.0;
                        let xz_sq = dx8 * dx8 + dz8 * dz8;
                        let inside = ((con_masks[j >> 6] >> (j & 63)) & 1) != 0;

                        let column = &self.columns[ci];
                        let (list, bounds_list) = if marked_only_near && near {
                            (&column.marked, &column.marked_bounds)
                        } else {
                            (&column.sections, &column.section_bounds)
                        };

                        if inside {
                            for &(y, slot) in list {
                                let key = (h.x, y, h.z);
                                if near && !reachable(key) {
                                    continue;
                                }
                                let (oy_f32, dy8_sq) =
                                    section_oy(y, min_y, cam_y, &y_oy_f32, &y_dy8_sq);
                                let distance = xz_sq + dy8_sq;
                                out.push(Visible {
                                    distance: distance.to_bits(),
                                    key,
                                    slot,
                                    origin: [min_x, oy_f32, min_z],
                                });
                            }
                        } else if tight {
                            for (&(y, slot), &[bmin_off, bmax_off]) in list.iter().zip(bounds_list)
                            {
                                let key = (h.x, y, h.z);
                                if near && !reachable(key) {
                                    continue;
                                }
                                let (oy_f32, dy8_sq) =
                                    section_oy(y, min_y, cam_y, &y_oy_f32, &y_dy8_sq);
                                let origin = Vec3::new(min_x, oy_f32, min_z);
                                sec_batch.push(
                                    Visible {
                                        distance: (xz_sq + dy8_sq).to_bits(),
                                        key,
                                        slot,
                                        origin: [min_x, oy_f32, min_z],
                                    },
                                    origin + bmin_off,
                                    origin + bmax_off,
                                    frustum,
                                    out,
                                );
                            }
                        } else {
                            let sixteen = Vec3::splat(16.0);
                            for &(y, slot) in list {
                                let key = (h.x, y, h.z);
                                if near && !reachable(key) {
                                    continue;
                                }
                                let (oy_f32, dy8_sq) =
                                    section_oy(y, min_y, cam_y, &y_oy_f32, &y_dy8_sq);
                                let origin = Vec3::new(min_x, oy_f32, min_z);
                                sec_batch.push(
                                    Visible {
                                        distance: (xz_sq + dy8_sq).to_bits(),
                                        key,
                                        slot,
                                        origin: [min_x, oy_f32, min_z],
                                    },
                                    origin,
                                    origin + sixteen,
                                    frustum,
                                    out,
                                );
                            }
                        }
                    }
                }
                count = 0;
            }
        }
        sec_batch.flush(frustum, out);
    }
}

/// Walk-scoped 128-section SoA staging buffer so partially-inside sections across surviving
/// columns coalesce into full SIMD batches instead of dispatching once per column.
const PENDING_SEC_BATCH: usize = 128;

struct PendingSectionBatch {
    len: usize,
    items: [Visible; PENDING_SEC_BATCH],
    min_x: [f32; PENDING_SEC_BATCH],
    min_y: [f32; PENDING_SEC_BATCH],
    min_z: [f32; PENDING_SEC_BATCH],
    max_x: [f32; PENDING_SEC_BATCH],
    max_y: [f32; PENDING_SEC_BATCH],
    max_z: [f32; PENDING_SEC_BATCH],
}

impl PendingSectionBatch {
    #[inline]
    fn new() -> Self {
        Self {
            len: 0,
            items: [Visible {
                distance: 0,
                key: (0, 0, 0),
                slot: 0,
                origin: [0.0; 3],
            }; PENDING_SEC_BATCH],
            min_x: [0.0; PENDING_SEC_BATCH],
            min_y: [0.0; PENDING_SEC_BATCH],
            min_z: [0.0; PENDING_SEC_BATCH],
            max_x: [0.0; PENDING_SEC_BATCH],
            max_y: [0.0; PENDING_SEC_BATCH],
            max_z: [0.0; PENDING_SEC_BATCH],
        }
    }

    #[inline(always)]
    fn push(
        &mut self,
        vis: Visible,
        lo: Vec3,
        hi: Vec3,
        frustum: &impl Cull,
        out: &mut Vec<Visible>,
    ) {
        let i = self.len;
        self.items[i] = vis;
        self.min_x[i] = lo.x;
        self.min_y[i] = lo.y;
        self.min_z[i] = lo.z;
        self.max_x[i] = hi.x;
        self.max_y[i] = hi.y;
        self.max_z[i] = hi.z;
        self.len = i + 1;
        if self.len == PENDING_SEC_BATCH {
            self.flush(frustum, out);
        }
    }

    #[inline]
    fn flush(&mut self, frustum: &impl Cull, out: &mut Vec<Visible>) {
        let len = self.len;
        if len == 0 {
            return;
        }
        let batch = AabbBatch {
            min_x: &self.min_x[..len],
            min_y: &self.min_y[..len],
            min_z: &self.min_z[..len],
            max_x: &self.max_x[..len],
            max_y: &self.max_y[..len],
            max_z: &self.max_z[..len],
        };
        let mut masks = [0u64; PENDING_SEC_BATCH / 64];
        frustum.intersects_batch_masks(&batch, &mut masks);
        for (w_idx, &word) in masks[..len.div_ceil(64)].iter().enumerate() {
            let mut m = word;
            while m != 0 {
                let bit = m.trailing_zeros() as usize;
                m &= m - 1;
                out.push(self.items[w_idx * 64 + bit]);
            }
        }
        self.len = 0;
    }
}

#[cfg(test)]
#[path = "resident_tests.rs"]
mod tests;
