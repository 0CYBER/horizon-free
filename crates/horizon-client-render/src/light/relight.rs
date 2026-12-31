use super::*;

/// Resident chunks the incremental relighter reads and writes.
pub trait LightWorld {
    /// Section `s` of chunk (cx, cz), None unless the chunk is loaded and lit.
    fn section(&self, cx: i32, s: usize, cz: i32) -> Option<&Arc<Section>>;
    /// Replace the light of a section `section` returned.
    fn set_section_light(&mut self, cx: i32, s: usize, cz: i32, light: Light);
    /// The column the world's chunks hold (its level's).
    fn layout(&self) -> ColumnLayout;
    /// What a part answered for the `dynamic_light` cell at (x, y, z), if its chunk holds an
    /// answer (`Chunk::dynamic_emission`).
    fn dynamic_emission(&self, x: i32, y: i32, z: i32) -> Option<u8>;
}
impl<S: std::hash::BuildHasher> LightWorld for HashMap<(i32, i32), Arc<Chunk>, S> {
    fn layout(&self) -> ColumnLayout {
        self.values()
            .next()
            .map_or(ColumnLayout::VANILLA, |c| c.layout())
    }
    fn dynamic_emission(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let chunk = self.get(&(x >> 4, z >> 4))?;
        chunk
            .dynamic_emission
            .get(&chunk.dynamic_cell(x, y, z)?)
            .copied()
    }
    fn section(&self, cx: i32, s: usize, cz: i32) -> Option<&Arc<Section>> {
        self.get(&(cx, cz))
            .filter(|c| c.lit)
            .map(|c| &c.sections[s])
    }
    fn set_section_light(&mut self, cx: i32, s: usize, cz: i32, light: Light) {
        if let Some(chunk) = self.get_mut(&(cx, cz)) {
            Arc::make_mut(&mut Arc::make_mut(chunk).sections[s]).light = light;
        }
    }
}
/// The sections one relight touches, held for the whole flood fill so each
/// cell access is an array index instead of a chunk lookup. Light a section
/// gets written is copied out on the first write and stored back by `finish`.
pub(super) struct Region<'w, 's> {
    world: &'w mut dyn LightWorld,
    layout: ColumnLayout,
    slots: &'s mut Vec<Slot>,
    /// Section key (cx, s, cz) to slot, `NONE` where the chunk isn't lit.
    index: &'s mut FxHashMap<Pos, u32>,
    last: (Pos, u32),
}
pub(super) struct Slot {
    pub(super) key: Pos,
    /// The world's section; its light is the value before this relight.
    pub(super) section: Arc<Section>,
    pub(super) light: Option<Box<[u8; 4096]>>,
    /// Lazy palette emission cache for `lt_sources`: 0 = unknown, 1 = none, 2 = may emit.
    pub(super) has_emitters: u8,
    /// Lazy palette shape cache for `relight_layer`: 0 = unknown, 1 = none, 2 = may have shaped.
    pub(super) has_shaped: u8,
}
impl Slot {
    #[inline(always)]
    fn level_at(&self, sky: bool, i: usize) -> u8 {
        let packed = match &self.light {
            Some(light) => light[i],
            None => self.section.light(i),
        };
        if sky { packed >> 4 } else { packed & 15 }
    }
    #[inline(always)]
    fn set_level_at(&mut self, sky: bool, i: usize, value: u8) {
        let light = self
            .light
            .get_or_insert_with(|| self.section.light.to_array());
        let old = light[i];
        light[i] = if sky {
            (old & 0x0F) | (value << 4)
        } else {
            (old & 0xF0) | value
        };
    }
    #[inline]
    fn may_emit(&mut self, tables: &LightTables) -> bool {
        if self.has_emitters == 0 {
            let emits = if self.section.blocks.bits() == 0 {
                tables.info[self.section.get(0) as usize] > 0xFFFF
            } else if let Some(list) = self.section.blocks.palette() {
                list.iter().any(|&id| tables.info[id as usize] > 0xFFFF)
            } else {
                true
            };
            self.has_emitters = if emits { 2 } else { 1 };
        }
        self.has_emitters == 2
    }
    #[inline]
    fn may_be_shaped(&mut self, tables: &LightTables) -> bool {
        if self.has_shaped == 0 {
            let shaped = if self.section.blocks.bits() == 0 {
                tables.packed_of(self.section.get(0) as usize) >= 16
            } else if let Some(list) = self.section.blocks.palette() {
                list.iter().any(|&id| tables.packed_of(id as usize) >= 16)
            } else {
                true
            };
            self.has_shaped = if shaped { 2 } else { 1 };
        }
        self.has_shaped == 2
    }
}
const NONE: u32 = u32::MAX;
impl Drop for Region<'_, '_> {
    fn drop(&mut self) {
        // Never retain `Arc<Section>` references in thread-local scratch across calls
        // or unwinds, so world sections stay uniquely owned for in-place `Arc::make_mut`.
        self.slots.clear();
        self.index.clear();
    }
}
impl<'w, 's> Region<'w, 's> {
    fn new(world: &'w mut dyn LightWorld, scratch: &'s mut RegionScratch) -> Self {
        scratch.slots.clear();
        scratch.index.clear();
        Self {
            layout: world.layout(),
            world,
            slots: &mut scratch.slots,
            index: &mut scratch.index,
            last: ((i32::MIN, 0, 0), NONE),
        }
    }
    #[inline(always)]
    fn slot(&mut self, x: i32, y: i32, z: i32) -> Option<usize> {
        let s = self.layout.section_index(y)?;
        let key = (x >> 4, s as i32, z >> 4);
        if self.last.0 != key {
            self.last = (key, self.load(key));
        }
        (self.last.1 != NONE).then_some(self.last.1 as usize)
    }
    fn load(&mut self, key: Pos) -> u32 {
        if let Some(&slot) = self.index.get(&key) {
            return slot;
        }
        let slot = match self.world.section(key.0, key.1 as usize, key.2) {
            Some(section) => {
                self.slots.push(Slot {
                    key,
                    section: section.clone(),
                    light: None,
                    has_emitters: 0,
                    has_shaped: 0,
                });
                (self.slots.len() - 1) as u32
            }
            None => NONE,
        };
        self.index.insert(key, slot);
        slot
    }
    /// What a cell of known `state` emits: its state's light, or a `dynamic_light` state's
    /// stored answer.
    #[inline]
    fn emission_of(&self, tables: &LightTables, state: u32, x: i32, y: i32, z: i32) -> u8 {
        let info = tables.info[state as usize];
        if info <= 0xFFFF {
            return 0;
        }
        let own = ((info >> 16) & 15) as u8;
        if info & DYNAMIC == 0 {
            own
        } else {
            self.world.dynamic_emission(x, y, z).unwrap_or(own).min(15)
        }
    }
    /// Store back the light of every section whose values changed and record
    /// the exact changed cell classes in `changed`, and every column the flood
    /// fill wrote, net change or not (`LightChanges::touched`).
    fn finish(self, changed: &mut LightChanges) {
        for slot in self.slots.drain(..) {
            let Some(light) = slot.light else {
                continue;
            };
            changed.touched.insert((slot.key.0, slot.key.2));
            let classes = classes_differing_light(&slot.section.light, &light);
            if classes == 0 {
                continue;
            }
            changed.add(slot.key, classes);
            // Drop the clone first so the world's section isn't copied.
            drop(slot.section);
            let (cx, s, cz) = slot.key;
            self.world
                .set_section_light(cx, s as usize, cz, Light::packed(light));
        }
    }
}
pub(super) type Pos = (i32, i32, i32);
/// Changed light by section, as vanilla's light engine reports it to
/// `LevelRenderer` (`setSectionDirty`) instead of cell by cell: for each
/// section (x, section index, z), a bit per class of position the changed
/// cells take in it, `3 * 3 * 3` classes for the low face, the inside and the
/// high face of each axis. Meshes sample light one block across a face, so the
/// class says which neighbouring sections a change dirties too.
#[derive(Clone, Debug, Default)]
pub struct LightChanges {
    sections: FxHashMap<Pos, u32>,
    /// The column the section indexes count in.
    layout: ColumnLayout,
    /// Columns (x, z) a relight wrote light in, also where a cell went dark and came back to
    /// the same level: `beside_unlit` needs them, as the light an unlit neighbour sends in can
    /// differ from what the edit restored.
    touched: FxHashSet<(i32, i32)>,
    /// Cells a relight was asked for on a column's side face, also where no light changed:
    /// the edit may have opened the face to light from the column beyond (`beside_unlit`).
    edges: Vec<Pos>,
}
/// The changed cells only: `touched` is a relight's working set, not a change.
impl PartialEq for LightChanges {
    fn eq(&self, other: &Self) -> bool {
        self.sections == other.sections && self.layout == other.layout
    }
}
impl LightChanges {
    /// Changes in chunks of `layout`: what the relighter or a light job adds
    /// after this (they all come from one level).
    pub fn keyed(&mut self, layout: ColumnLayout) {
        debug_assert!(self.sections.is_empty() || self.layout == layout);
        self.layout = layout;
    }
    /// A cell whose stored light changed.
    #[inline]
    pub fn push(&mut self, (x, y, z): Pos) {
        let key = (x >> 4, (y - self.layout.min_y()) >> 4, z >> 4);
        *self.sections.entry(key).or_default() |= 1 << Self::class(x, y, z);
    }
    /// Cells of section `key` (x, section index, z) in the given classes.
    pub fn add(&mut self, key: Pos, classes: u32) {
        *self.sections.entry(key).or_default() |= classes;
    }
    /// The class of a cell in its section: per axis 0 on the low face, 1
    /// inside, 2 on the high face.
    fn class(x: i32, y: i32, z: i32) -> u32 {
        let axis = |v: i32| match v & 15 {
            0 => 0,
            15 => 2,
            _ => 1,
        };
        axis(x) + 3 * axis(y) + 9 * axis(z)
    }
    /// The classes (bit `class`) of the cells, in a section's index order (`y << 8 | z << 4 | x`), where `a` and
    /// `b` differ.
    pub fn classes_differing<T: PartialEq>(a: &[T; 4096], b: &[T; 4096]) -> u32 {
        let mut classes = 0;
        // (a row of 16 along x at a time: the rows alike, most of them, cost one comparison)
        let (rows_a, rows_b) = (a.as_chunks::<16>().0, b.as_chunks::<16>().0);
        for (row, (ra, rb)) in rows_a.iter().zip(rows_b).enumerate() {
            if ra == rb {
                continue;
            }
            let (y, z) = ((row >> 4) as i32, (row & 15) as i32);
            for x in 0..16 {
                if ra[x] != rb[x] {
                    classes |= 1 << Self::class(x as i32, y, z);
                }
            }
        }
        classes
    }
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }
    /// The sections (x, section index, z) holding changed cells.
    pub fn sections(&self) -> impl Iterator<Item = Pos> + '_ {
        self.sections.keys().copied()
    }
    /// Every section (x, section index, z) whose cells lie within one block
    /// of a changed cell, section indexes outside the column left out (a
    /// section next to several changed ones comes once for each).
    pub fn dirty_sections(&self, mut out: impl FnMut(Pos)) {
        // Per class, the bit set of neighbour offsets (dx, dy, dz in -1..=1,
        // bit (dx + 1) + 3 (dy + 1) + 9 (dz + 1)) its cells reach.
        const REACH: [u32; 27] = {
            let mut reach = [0; 27];
            let mut class = 0;
            while class < 27 {
                let axis = [class % 3, class / 3 % 3, class / 9];
                let mut offset = 0;
                while offset < 27 {
                    let d = [offset % 3, offset / 3 % 3, offset / 9];
                    // Every class reaches its own section (d = 1, offset 0);
                    // the low face also -1 (d = 0), the high face +1 (d = 2).
                    if (d[0] == 1 || d[0] == axis[0])
                        && (d[1] == 1 || d[1] == axis[1])
                        && (d[2] == 1 || d[2] == axis[2])
                    {
                        reach[class] |= 1 << offset;
                    }
                    offset += 1;
                }
                class += 1;
            }
            reach
        };
        let sections = self.layout.sections() as i32;
        for (&(x, sy, z), &classes) in &self.sections {
            let mut offsets = 0;
            let mut rest = classes;
            while rest != 0 {
                offsets |= REACH[rest.trailing_zeros() as usize];
                rest &= rest - 1;
            }
            while offsets != 0 {
                let o = offsets.trailing_zeros() as i32;
                offsets &= offsets - 1;
                let s = sy + o / 3 % 3 - 1;
                if (0..sections).contains(&s) {
                    out((x + o % 3 - 1, s, z + o / 9 - 1));
                }
            }
        }
    }
}
#[inline(always)]
fn axis_class(v: usize) -> u32 {
    match v & 15 {
        0 => 0,
        15 => 2,
        _ => 1,
    }
}

#[inline]
fn row_diff_classes(row: usize, ra: &[u8; 16], rb: &[u8; 16]) -> u32 {
    if ra == rb {
        return 0;
    }
    let base = 3 * axis_class(row >> 4) + 9 * axis_class(row & 15);
    let mut classes = 0u32;
    if ra[0] != rb[0] {
        classes |= 1 << base;
    }
    if ra[15] != rb[15] {
        classes |= 1 << (base + 2);
    }
    if ra[1..15] != rb[1..15] {
        classes |= 1 << (base + 1);
    }
    classes
}

/// The classes (bit `LightChanges::class`) of the cells, in section index order
/// (`y << 8 | z << 4 | x`), where `old` and `new` differ.
pub(super) fn classes_differing_light(old: &Light, new: &[u8; 4096]) -> u32 {
    let mut classes = 0u32;
    let rows_new = new.as_chunks::<16>().0;
    match old {
        Light::Uniform(v) => {
            let uniform = [*v; 16];
            for (row, rb) in rows_new.iter().enumerate() {
                classes |= row_diff_classes(row, &uniform, rb);
            }
        }
        Light::Sky(..) | Light::Block(..) | Light::Full(..) => {
            let mut old_row = [0u8; 16];
            for (row, rb) in rows_new.iter().enumerate() {
                old.copy_run(row << 4, &mut old_row);
                classes |= row_diff_classes(row, &old_row, rb);
            }
        }
    }
    classes
}

/// `ChunkSkyLightSources`: the Y of the upper block of the highest occluded
/// edge in the column (every block at or above it is a sky source).
/// Reads sections directly from `world` without cloning `Arc<Section>` into
/// `Region::slots`.
pub(super) fn lowest_sky_source(
    world: &Region<'_, '_>,
    tables: &LightTables,
    x: i32,
    z: i32,
) -> i32 {
    let layout = world.layout;
    let (min_y, max_y) = (layout.min_y(), layout.max_y());
    let sections = layout.sections();
    if sections == 0 {
        return min_y;
    }
    let (cx, cz) = (x >> 4, z >> 4);
    let col_i = (((z & 15) << 4) | (x & 15)) as usize;
    let mut s = sections - 1;
    let Some(mut section) = world.world.section(cx, s, cz) else {
        return min_y;
    };
    let mut y = max_y - 1;
    let mut top = tables.packed_of(section.get((15 << 8) | col_i) as usize);
    while y > min_y {
        let next_y = y - 1;
        let next_s = ((next_y - min_y) >> 4) as usize;
        if next_s != s {
            let Some(sec) = world.world.section(cx, next_s, cz) else {
                break;
            };
            s = next_s;
            section = sec;
        }
        // A section of one state that lets light through itself (the air of
        // a tall column) holds no source edge: go to its bottom block.
        if section.blocks.bits() == 0 {
            let state = tables.packed_of(section.get(0) as usize);
            if state == top && !tables.packed_edge_occluded(top, top) {
                y = layout.section_y(s);
                continue;
            }
        }
        let bottom =
            tables.packed_of(section.get((((next_y & 15) as usize) << 8) | col_i) as usize);
        if tables.packed_edge_occluded(top, bottom) {
            return y;
        }
        top = bottom;
        y = next_y;
    }
    min_y
}
/// Vanilla's `checkBlock` + `runLightUpdates` for changed positions on
/// resident, lit chunks: clear the light that may have come through or from
/// the old states (decrease pass), then re-seed sources and propagate back in
/// from the brighter boundary (increase pass). Adds every position whose
/// stored light changed to `changed`, for remeshing. `force` clears around each position
/// as if it had been fully lit, for light computed from outdated blocks.
pub fn relight(
    world: &mut impl LightWorld,
    tables: &LightTables,
    sky_light: bool,
    positions: &[Pos],
    force: bool,
    changed: &mut LightChanges,
) {
    changed.keyed(world.layout());
    if positions.is_empty() {
        return;
    }
    changed.edges.extend(
        positions
            .iter()
            .filter(|&&(x, _, z)| matches!(x & 15, 0 | 15) || matches!(z & 15, 0 | 15)),
    );
    let mut run = |scratch: &mut RelightScratch| {
        scratch.clear();
        {
            let mut region = Region::new(world, &mut scratch.region);
            relight_region(
                &mut region,
                tables,
                sky_light,
                positions,
                force,
                &mut scratch.queues,
                &mut scratch.sky_seeds,
            );
            region.finish(changed);
        }
        scratch.clear();
    };
    let reused = RELIGHT_SCRATCH
        .try_with(|cell| {
            if let Ok(mut scratch) = cell.try_borrow_mut() {
                run(&mut scratch);
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !reused {
        let mut local = RelightScratch::new();
        run(&mut local);
    }
}
/// The columns `changed` touched that border a loaded column not lit yet
/// (`unlit`). `relight` reads and writes only lit columns, so an edit's
/// darkening can take away light such a neighbour sends in and never put it
/// back, and nothing relights the column when that neighbour's own light
/// lands: an air block at 0 beside one at 6 (#2786). Vanilla's light engine
/// keeps one light storage for every chunk, so its edits and its chunk
/// lighting see each other. These columns need a full light job, which
/// lights them from the blocks of their whole 3x3, that neighbour's included.
/// Only an edit that reaches such a neighbour asks for them.
pub fn beside_unlit(changed: &LightChanges, unlit: impl Fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
    if !reaches_unlit(changed, &unlit) {
        return Vec::new();
    }
    let mut columns: Vec<(i32, i32)> = changed
        .sections()
        .map(|(x, _, z)| (x, z))
        .chain(changed.touched.iter().copied())
        .collect();
    columns.sort_unstable();
    columns.dedup();
    columns.retain(|&(x, z)| {
        (-1..=1).any(|dz| (-1..=1).any(|dx| (dx, dz) != (0, 0) && unlit(x + dx, z + dz)))
    });
    columns
}
/// Whether the edited cells, or the light they changed, reach a face shared with an
/// `unlit` column. Light passes between two columns only through that face, so a relight that
/// left every cell on it as it was, away from the edits, already holds what a full job would.
pub(super) fn reaches_unlit(changed: &LightChanges, unlit: impl Fn(i32, i32) -> bool) -> bool {
    changed.edges.iter().any(|&(x, _, z)| {
        let (cx, cz) = (x >> 4, z >> 4);
        (x & 15 == 0 && unlit(cx - 1, cz))
            || (x & 15 == 15 && unlit(cx + 1, cz))
            || (z & 15 == 0 && unlit(cx, cz - 1))
            || (z & 15 == 15 && unlit(cx, cz + 1))
    }) || changed.sections.iter().any(|(&(x, _, z), &classes)| {
        // Classes (`LightChanges::class`) on the low and high face of x, and of z.
        const X_LOW: u32 = {
            let (mut mask, mut class) = (0, 0);
            while class < 27 {
                mask |= 1 << class;
                class += 3;
            }
            mask
        };
        const FACES: [(u32, i32, i32); 4] = [
            (X_LOW, -1, 0),
            (X_LOW << 2, 1, 0),
            (0x1FF, 0, -1),
            (0x1FF << 18, 0, 1),
        ];
        FACES
            .iter()
            .any(|&(mask, dx, dz)| classes & mask != 0 && unlit(x + dx, z + dz))
    })
}
pub(super) fn relight_region(
    world: &mut Region<'_, '_>,
    tables: &LightTables,
    sky_light: bool,
    positions: &[Pos],
    force: bool,
    queues: &mut RelightQueues,
    sky_seeds: &mut Vec<Pos>,
) {
    crate::spans::time("lt_block", || {
        relight_layer(world, tables, false, positions, force, queues)
    });
    if sky_light {
        let layout = world.layout;
        let (min_y, max_y, sections) = (layout.min_y(), layout.max_y(), layout.sections());
        sky_seeds.clear();
        sky_seeds.extend_from_slice(positions);
        queues.sources.clear();
        crate::spans::time("lt_columns", || {
            for &(x, _, z) in positions {
                if queues.sources.contains_key(&(x, z)) {
                    continue;
                }
                let source = lowest_sky_source(world, tables, x, z);
                queues.sources.insert((x, z), source);
                let (cx, cz) = (x >> 4, z >> 4);
                let col_i = (((z & 15) << 4) | (x & 15)) as usize;
                // Cells whose source status changed: non-15 at or above the new
                // lowest source, and old 15s (sources) below it. `lt_block` never
                // mutates sky nibbles, so we inspect `world.world.section` directly
                // and skip uniform `sky == 15` sections in O(1).
                if source < max_y {
                    let start_s = ((source - min_y) >> 4) as usize;
                    for s in start_s..sections {
                        let Some(section) = world.world.section(cx, s, cz) else {
                            continue;
                        };
                        let sec_y = layout.section_y(s);
                        let y_lo = source.max(sec_y);
                        let y_hi = sec_y + 15;
                        match &section.light {
                            Light::Uniform(v) if (v >> 4) == 15 => continue,
                            Light::Block(_, sky_val) if *sky_val == 15 => continue,
                            Light::Uniform(_) | Light::Block(..) => {
                                for y in y_lo..=y_hi {
                                    sky_seeds.push((x, y, z));
                                }
                            }
                            Light::Sky(rows, _) => {
                                for y in y_lo..=y_hi {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if rows.get(i) != 15 {
                                        sky_seeds.push((x, y, z));
                                    }
                                }
                            }
                            Light::Full(a) => {
                                for y in y_lo..=y_hi {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if a.sky.get(i) != 15 {
                                        sky_seeds.push((x, y, z));
                                    }
                                }
                            }
                        }
                    }
                }
                if source > min_y {
                    let mut y = source - 1;
                    let mut s = ((y - min_y) >> 4) as usize;
                    while let Some(section) = world.world.section(cx, s, cz) {
                        let sec_y = layout.section_y(s);
                        match &section.light {
                            Light::Uniform(v) if (v >> 4) != 15 => break,
                            Light::Block(_, sky_val) if *sky_val != 15 => break,
                            Light::Uniform(_) | Light::Block(..) => {
                                while y >= sec_y {
                                    sky_seeds.push((x, y, z));
                                    y -= 1;
                                }
                            }
                            Light::Sky(rows, _) => {
                                let mut stopped = false;
                                while y >= sec_y {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if rows.get(i) == 15 {
                                        sky_seeds.push((x, y, z));
                                        y -= 1;
                                    } else {
                                        stopped = true;
                                        break;
                                    }
                                }
                                if stopped {
                                    break;
                                }
                            }
                            Light::Full(a) => {
                                let mut stopped = false;
                                while y >= sec_y {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if a.sky.get(i) == 15 {
                                        sky_seeds.push((x, y, z));
                                        y -= 1;
                                    } else {
                                        stopped = true;
                                        break;
                                    }
                                }
                                if stopped {
                                    break;
                                }
                            }
                        }
                        if s == 0 {
                            break;
                        }
                        s -= 1;
                    }
                }
            }
        });
        crate::spans::time("lt_sky", || {
            relight_layer(world, tables, true, sky_seeds, force, queues)
        });
    }
}
pub(super) fn relight_layer(
    world: &mut Region<'_, '_>,
    tables: &LightTables,
    sky: bool,
    seeds: &[Pos],
    force: bool,
    queues: &mut RelightQueues,
) {
    queues.decrease.clear();
    queues.cleared.clear();
    for bucket in &mut queues.increase {
        bucket.clear();
    }

    if seeds.len() > queues.decrease.capacity() {
        queues.decrease.reserve(seeds.len());
    }
    if seeds.len() > queues.cleared.capacity() {
        queues.cleared.reserve(seeds.len());
    }

    let decrease = &mut queues.decrease;
    let cleared = &mut queues.cleared;
    let increase = &mut queues.increase;
    for &p in seeds {
        let Some(slot_idx) = world.slot(p.0, p.1, p.2) else {
            continue;
        };
        let i = index(p.0, p.1, p.2);
        let old = world.slots[slot_idx].level_at(sky, i);
        // `BlockLightEngine.checkNode`: a block emitting at least the light
        // already there keeps it and pulls its neighbours' light in. Clearing
        // it would darken and relight everything it lit (flowing lava next to
        // lava: thousands of cells per block).
        if !sky && !force && old > 0 {
            let state = world.slots[slot_idx].section.get(i);
            let emission = world.emission_of(tables, state, p.0, p.1, p.2);
            if emission >= old {
                if emission > old {
                    world.slots[slot_idx].set_level_at(false, i, emission);
                }
                decrease.push_back((p, 0));
                if emission > 1 {
                    let shaped = if tables.packed_of(state as usize) >= 16 {
                        FROM_SHAPED
                    } else {
                        0
                    };
                    increase[(emission - 2) as usize]
                        .push(IncreaseEntry::new(p, ALL_DIRS_U8 | shaped));
                }
                continue;
            }
        }
        if old > 0 {
            world.slots[slot_idx].set_level_at(sky, i, 0);
        }
        cleared.push(p);
        decrease.push_back((p, if force { 15 } else { old }));
    }
    while let Some((p, from)) = decrease.pop_front() {
        let Some(from_slot) = world.slot(p.0, p.1, p.2) else {
            continue;
        };
        let from_i = index(p.0, p.1, p.2);
        let (lx, ly, lz) = (from_i & 15, from_i >> 8, (from_i >> 4) & 15);
        let clear_sky_down = sky && from == 15;
        macro_rules! step_decrease {
            ($d:expr, $q:expr, $same_section:expr, $same_i:expr, $dir:tt) => {{
                let q = $q;
                let resolved = if $same_section {
                    Some((from_slot, $same_i))
                } else {
                    world.slot(q.0, q.1, q.2).map(|s| (s, index(q.0, q.1, q.2)))
                };
                if let Some((to_slot, to_i)) = resolved {
                    let l = world.slots[to_slot].level_at(sky, to_i);
                    if l != 0 {
                        if step_decrease!(@cond $dir, l) {
                            world.slots[to_slot].set_level_at(sky, to_i, 0);
                            cleared.push(q);
                            decrease.push_back((q, l));
                        } else if l > 1 {
                            let dirs = if force { ALL_DIRS_U8 } else { 1u8 << ($d ^ 1) };
                            let shaped = if world.slots[to_slot].may_be_shaped(tables) {
                                FROM_SHAPED
                            } else {
                                0
                            };
                            increase[(l - 2) as usize].push(IncreaseEntry::new(q, dirs | shaped));
                        }
                    }
                }
            }};
            (@cond down, $l:expr) => {
                $l < from || (clear_sky_down && $l == 15)
            };
            (@cond other, $l:expr) => {
                $l < from
            };
        }
        // Sky light runs straight down without loss, so a 15 below a cleared 15
        // may have come from it too.
        step_decrease!(0, (p.0, p.1 - 1, p.2), ly > 0, from_i - 256, down);
        step_decrease!(1, (p.0, p.1 + 1, p.2), ly < 15, from_i + 256, other);
        step_decrease!(2, (p.0, p.1, p.2 - 1), lz > 0, from_i - 16, other);
        step_decrease!(3, (p.0, p.1, p.2 + 1), lz < 15, from_i + 16, other);
        step_decrease!(4, (p.0 - 1, p.1, p.2), lx > 0, from_i - 1, other);
        step_decrease!(5, (p.0 + 1, p.1, p.2), lx < 15, from_i + 1, other);
    }
    // Sources inside the cleared area light up again.
    let sources = &mut queues.sources;
    let mut last_xz = (i32::MIN, i32::MIN);
    let mut last_lowest = 0;
    crate::spans::time("lt_sources", || {
        if sky {
            for &p in &*cleared {
                let lowest = if (p.0, p.2) == last_xz {
                    last_lowest
                } else {
                    let lowest = *sources
                        .entry((p.0, p.2))
                        .or_insert_with(|| lowest_sky_source(world, tables, p.0, p.2));
                    last_xz = (p.0, p.2);
                    last_lowest = lowest;
                    lowest
                };
                if p.1 >= lowest
                    && let Some(slot_idx) = world.slot(p.0, p.1, p.2)
                {
                    let i = index(p.0, p.1, p.2);
                    if world.slots[slot_idx].level_at(true, i) < 15 {
                        world.slots[slot_idx].set_level_at(true, i, 15);
                        let dirs = if force {
                            ALL_DIRS_U8
                        } else if p.1 > lowest {
                            ALL_DIRS_U8 & !(DIR_UP_U8 | DIR_DOWN_U8)
                        } else {
                            ALL_DIRS_U8 & !DIR_UP_U8
                        };
                        let shaped = if world.slots[slot_idx].may_be_shaped(tables) {
                            FROM_SHAPED
                        } else {
                            0
                        };
                        increase[13].push(IncreaseEntry::new(p, dirs | shaped));
                    }
                }
            }
        } else {
            for &p in &*cleared {
                let Some(slot_idx) = world.slot(p.0, p.1, p.2) else {
                    continue;
                };
                if !world.slots[slot_idx].may_emit(tables) {
                    continue;
                }
                let i = index(p.0, p.1, p.2);
                let state = world.slots[slot_idx].section.get(i);
                let seed = world.emission_of(tables, state, p.0, p.1, p.2);
                if seed > world.slots[slot_idx].level_at(false, i) {
                    world.slots[slot_idx].set_level_at(false, i, seed);
                    if seed > 1 {
                        let shaped = if tables.packed_of(state as usize) >= 16 {
                            FROM_SHAPED
                        } else {
                            0
                        };
                        increase[(seed - 2) as usize]
                            .push(IncreaseEntry::new(p, ALL_DIRS_U8 | shaped));
                    }
                }
            }
        }
    });
    // 14-bucket descending BFS (levels 15 down to 2) with light-first pruning,
    // 6-bit direction masks, `from_shaped` skip, and single-slot same-section
    // neighbour expansion.
    for b in (0..14).rev() {
        let l = (b + 2) as u8;
        let min_threshold = l - 1;
        let (lower, rest) = increase.split_at_mut(b);
        for &entry in &rest[0] {
            let p = entry.pos;
            let Some(from_slot) = world.slot(p.0, p.1, p.2) else {
                continue;
            };
            let from_i = index(p.0, p.1, p.2);
            if world.slots[from_slot].level_at(sky, from_i) != l {
                continue;
            }
            let dirs = entry.flags;
            let from_shaped = dirs & FROM_SHAPED != 0;
            let mut from_p: Option<u16> = None;
            let (lx, ly, lz) = (from_i & 15, from_i >> 8, (from_i >> 4) & 15);
            macro_rules! step_increase {
                ($d:expr, $q:expr, $same_section:expr, $same_i:expr) => {{
                    if dirs & (1u8 << $d) != 0 {
                        let q = $q;
                        let resolved = if $same_section {
                            Some((from_slot, $same_i))
                        } else {
                            world.slot(q.0, q.1, q.2).map(|s| (s, index(q.0, q.1, q.2)))
                        };
                        if let Some((to_slot, to_i)) = resolved {
                            let ql = world.slots[to_slot].level_at(sky, to_i);
                            if ql < min_threshold {
                                let to_p = tables
                                    .packed_of(world.slots[to_slot].section.get(to_i) as usize);
                                let next = l.saturating_sub(((to_p & 0xF) as u8).max(1));
                                if next > ql {
                                    let unblocked = if !from_shaped {
                                        to_p < 16 || !tables.packed_blocked(0, to_p, $d)
                                    } else {
                                        let fp = *from_p.get_or_insert_with(|| {
                                            tables.packed_of(
                                                world.slots[from_slot].section.get(from_i) as usize,
                                            )
                                        });
                                        (fp | to_p) < 16 || !tables.packed_blocked(fp, to_p, $d)
                                    };
                                    if unblocked {
                                        world.slots[to_slot].set_level_at(sky, to_i, next);
                                        if next > 1 {
                                            let next_flags = (ALL_DIRS_U8 & !(1u8 << ($d ^ 1)))
                                                | if to_p >= 16 { FROM_SHAPED } else { 0 };
                                            lower[(next - 2) as usize]
                                                .push(IncreaseEntry::new(q, next_flags));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }};
            }
            step_increase!(0, (p.0, p.1 - 1, p.2), ly > 0, from_i - 256);
            step_increase!(1, (p.0, p.1 + 1, p.2), ly < 15, from_i + 256);
            step_increase!(2, (p.0, p.1, p.2 - 1), lz > 0, from_i - 16);
            step_increase!(3, (p.0, p.1, p.2 + 1), lz < 15, from_i + 16);
            step_increase!(4, (p.0 - 1, p.1, p.2), lx > 0, from_i - 1);
            step_increase!(5, (p.0 + 1, p.1, p.2), lx < 15, from_i + 1);
        }
        rest[0].clear();
    }
}
