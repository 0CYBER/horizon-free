//! Sky and block light for one chunk, flood-filled over its 3x3 neighbourhood
//! with vanilla's `LightEngine` rules:
//! - light entering a block loses `max(1, getLightDampening)` (`getOpacity`);
//! - it cannot cross a face where the two blocks' occlusion faces together
//!   cover the whole square (`shapeOccludes`, using `getFaceOcclusionShape`
//!   only for states with `canOcclude && useShapeForLightOcclusion`), which is
//!   what makes slabs, stairs, snow layers etc. block light directionally;
//! - sky sources run down each column to the first occluded edge
//!   (`ChunkSkyLightSources.isEdgeOccluded`: dampening != 0 or the faces
//!   between the two blocks occlude).
//!
//! The final values of vanilla's queue-based engine are the maximum over all
//! paths, so a flood fill to the fixed point reproduces them. Light travels at
//! most 15 blocks, so the 48-wide region determines the centre exactly.
//! `relight_block` applies vanilla's incremental decrease/increase passes
//! directly to resident chunks after a block change.
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, ColumnLayout, FullLight, Light, NibbleRows, Section, index},
};
use horizon_core::geometry::{Direction, ShapeOp, VoxelShape};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
};

mod face_cover;

const W: usize = 48;
/// Face ID 0: empty occlusion face; 1: the full square.
const EMPTY: u16 = 0;
const FULL: u16 = 1;
/// `LightTables::info`'s bit for a state whose block declares `dynamic_light`, above the emission
/// so its cells take the emitting path: they emit their chunk's stored answer
/// (`Chunk::dynamic_emission`), or the state's own light without one.
const DYNAMIC: u32 = 1 << 20;
/// The most cell configurations the 12 bits of a cell's type hold.
const MAX_TYPES: usize = 1 << 12;

#[derive(Clone, Copy)]
struct Cell {
    dampening: u8,
    emission: u8,
    /// The block declares `dynamic_light` (`hasDynamicLightEmission`).
    dynamic: bool,
    /// Any face is non-empty (`!isEmptyShape`), so edges need the face table.
    shaped: bool,
    faces: [u16; 6],
}
pub struct LightTables {
    cells: Vec<Cell>,
    /// `faceShapeOccludes(a, b)` for every pair of distinct face shapes.
    occludes: Vec<bool>,
    faces: usize,
    /// Number of distinct `(shaped, faces)` configurations.
    types: usize,
    /// Per state: `emission << 16 | type << 4 | dampening`, and [`DYNAMIC`]. The low 16 bits are
    /// what `light_chunk` stores per cell, so a cell costs 2 bytes and the
    /// flood fill never reads the (large) `cells` table.
    info: Vec<u32>,
    /// `blocked(type_a, type_b, direction)` as a bit per direction.
    block_masks: Vec<u8>,
    /// Any state is [`Cell::dynamic`]: without one, no chunk waits to be asked.
    dynamic: bool,
}
impl LightTables {
    /// Dampening and emission only: every occlusion face is empty.
    pub fn new(facts: &BlockFacts) -> Self {
        let mut tables = Self {
            cells: facts
                .states
                .iter()
                .map(|s| Cell {
                    dampening: s.dampening.min(15),
                    emission: s.emission.min(15),
                    dynamic: s.dynamic_light,
                    shaped: false,
                    faces: [EMPTY; 6],
                })
                .collect(),
            occludes: vec![false, true, true, true],
            faces: 2,
            types: 1,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.rebuild_cache();
        tables
    }
    /// Build the packed per-cell info and the per-configuration blocking masks
    /// used by `light_chunk`'s flood fill.
    fn rebuild_cache(&mut self) {
        let empty: (bool, [u16; 6]) = (false, [EMPTY; 6]);
        let mut by_config: HashMap<(bool, [u16; 6]), u16> = HashMap::new();
        by_config.insert(empty, 0);
        let mut configs: Vec<(bool, [u16; 6])> = vec![empty];
        let mut info = vec![0u32; self.cells.len()];
        let mut left_out = 0;
        for (id, cell) in self.cells.iter().enumerate() {
            let ty = *by_config
                .entry((cell.shaped, cell.faces))
                .or_insert_with(|| {
                    if configs.len() == MAX_TYPES {
                        // No number is left for it: its faces hold back no light.
                        left_out += 1;
                        return 0;
                    }
                    configs.push((cell.shaped, cell.faces));
                    (configs.len() - 1) as u16
                });
            let packed = u32::from(ty) << 4 | u32::from(cell.dampening.min(15));
            let dynamic = if cell.dynamic { DYNAMIC } else { 0 };
            info[id] = dynamic | u32::from(cell.emission.min(15)) << 16 | packed;
        }
        let types = configs.len();
        log::info!("light tables: {types} of {MAX_TYPES} cell configurations");
        if left_out > 0 {
            log::warn!(
                "light tables: {left_out} cell configurations past the {MAX_TYPES} there is room \
                 for; light passes through the faces of their blocks"
            );
        }
        // The region `light_chunk` floods over is filled with 0, and every air
        // cell of a section writes `info` of state 0 over it (`states_of`).
        debug_assert_eq!(info[0], 0, "state 0 (air) must hold no light info");
        let mut block_masks = vec![0u8; types * types];
        for a in 0..types {
            for b in 0..types {
                let (shaped_a, faces_a) = configs[a];
                let (shaped_b, faces_b) = configs[b];
                // `blocked`: an unshaped pair covers no face; otherwise the two
                // face shapes are compared through the `occludes` table.
                if !shaped_a && !shaped_b {
                    continue;
                }
                let mut mask = 0u8;
                for d in 0..6 {
                    if self.occludes[faces_a[d] as usize * self.faces + faces_b[d ^ 1] as usize] {
                        mask |= 1 << d;
                    }
                }
                block_masks[a * types + b] = mask;
            }
        }
        self.types = types;
        self.dynamic = self.cells.iter().any(|c| c.dynamic);
        self.info = info;
        self.block_masks = block_masks;
    }
    /// Full tables with the vanilla occlusion shapes from `occlusion.nbt`.
    pub fn load(root: &Path, registry: &BlockRegistry, facts: &BlockFacts) -> crate::Result<Self> {
        let occlusion = crate::models::load_occlusion(root, registry)?;
        Self::load_with_occlusion(&occlusion, facts)
    }
    /// [`Self::load`] with `occlusion` already read
    /// ([`crate::models::load_occlusion`]): the face visibility loaded beside
    /// these tables reads the same `occlusion.nbt`.
    pub fn load_with_occlusion(
        occlusion: &horizon_world::collision::CachedCollisionRegistry,
        facts: &BlockFacts,
    ) -> crate::Result<Self> {
        let mut tables = Self::new(facts);
        let block = VoxelShape::block();
        let mut shapes: Vec<VoxelShape> = vec![VoxelShape::empty(), block.clone()];
        let mut by_geometry: HashMap<Vec<u64>, u16> = HashMap::new();
        let mut by_shape: HashMap<*const VoxelShape, [u16; 6]> = HashMap::new();
        for (id, cell) in tables.cells.iter_mut().enumerate() {
            let state = &facts.states[id];
            // LightEngine.isEmptyShape: !canOcclude || !useShapeForLightOcclusion.
            if !state.can_occlude || !state.shape_occlusion {
                continue;
            }
            let Some(shape) = occlusion.cached_shape(BlockStateId(id as u32))? else {
                continue;
            };
            if shape.is_empty() {
                continue;
            }
            let faces = if let Some(faces) = by_shape.get(&std::ptr::from_ref(shape)) {
                *faces
            } else {
                let mut faces = [FULL; 6];
                // BlockState.initCache: solidRender shapes use the full faces.
                if shape.join_is_not_empty(&block, ShapeOp::XOR)? {
                    for direction in Direction::ALL {
                        let face = shape.face_shape(direction)?;
                        faces[direction as usize] = if face.is_empty() {
                            EMPTY
                        } else if face.same_identity(&block) {
                            FULL
                        } else {
                            let key: Vec<u64> = face
                                .boxes()
                                .iter()
                                .flat_map(|b| {
                                    b.min_position()
                                        .components()
                                        .into_iter()
                                        .chain(b.max_position().components())
                                })
                                .map(f64::to_bits)
                                .collect();
                            *by_geometry.entry(key).or_insert_with(|| {
                                shapes.push(face.clone());
                                (shapes.len() - 1) as u16
                            })
                        };
                    }
                }
                by_shape.insert(std::ptr::from_ref(shape), faces);
                faces
            };
            cell.faces = faces;
            cell.shaped = faces.iter().any(|f| *f != EMPTY);
        }
        let n = shapes.len();
        // Shapes.faceShapeOccludes: the two faces' union covers the whole square.
        tables.occludes = face_cover::table(&shapes, tables.cells.iter().map(|cell| cell.faces))?;
        tables.faces = n;
        tables.rebuild_cache();
        Ok(tables)
    }
    /// Assembled tables (tests and benchmarks).
    #[cfg(test)]
    fn from_parts(cells: Vec<Cell>, occludes: Vec<bool>, faces: usize) -> Self {
        let mut tables = Self {
            cells,
            occludes,
            faces,
            types: 0,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.rebuild_cache();
        tables
    }
    /// `info`'s low 16 bits for `state`: the packed cell `light_chunk` stores.
    #[inline(always)]
    fn packed_of(&self, state: usize) -> u16 {
        self.info[state] as u16
    }
    /// `LightEngine.shapeOccludes(from, to, direction)`.
    #[cfg(test)]
    #[inline]
    fn blocked(&self, from: usize, to: usize, direction: usize) -> bool {
        let (a, b) = (&self.cells[from], &self.cells[to]);
        if !a.shaped && !b.shaped {
            return false;
        }
        let fa = a.faces[direction] as usize;
        let fb = b.faces[direction ^ 1] as usize;
        self.occludes[fa * self.faces + fb]
    }
    /// `blocked` for two packed cells (`type << 4 | dampening`).
    #[inline]
    fn packed_blocked(&self, a: u16, b: u16, direction: usize) -> bool {
        self.block_masks[(a >> 4) as usize * self.types + (b >> 4) as usize] & (1 << direction) != 0
    }
    /// `ChunkSkyLightSources.isEdgeOccluded(top, bottom)`.
    #[cfg(test)]
    #[inline]
    fn edge_occluded(&self, top: usize, bottom: usize) -> bool {
        self.cells[bottom].dampening != 0 || self.blocked(top, bottom, Direction::Down as usize)
    }
    /// `edge_occluded` for two packed cells.
    #[inline]
    fn packed_edge_occluded(&self, top: u16, bottom: u16) -> bool {
        bottom & 0xF != 0
            || ((top | bottom) >= 16 && self.packed_blocked(top, bottom, Direction::Down as usize))
    }
    pub fn emission(&self, state: u32) -> u8 {
        self.cells[state as usize].emission
    }
    pub fn dampening(&self, state: u32) -> u8 {
        self.cells[state as usize].dampening
    }
    /// Whether a state change can change light (`hasDifferentLightProperties`). A
    /// `dynamic_light` state always can, even set to itself: its cell's answer may have changed.
    pub fn differs(&self, old: u32, new: u32) -> bool {
        let (a, b) = (&self.cells[old as usize], &self.cells[new as usize]);
        a.dynamic
            || b.dynamic
            || (old != new
                && (a.dampening != b.dampening || a.emission != b.emission || a.shaped || b.shaped))
    }
    /// Whether any block declares `dynamic_light`: without one, nothing is ever asked.
    pub fn any_dynamic(&self) -> bool {
        self.dynamic
    }
    /// Whether the block of `state` declares `dynamic_light` (`hasDynamicLightEmission`).
    pub fn is_dynamic(&self, state: u32) -> bool {
        self.cells.get(state as usize).is_some_and(|c| c.dynamic)
    }
    /// Whether the section may hold a `dynamic_light` state: one look at its palette (one of the
    /// global palette may hold any).
    fn section_holds_dynamic(&self, section: &Section) -> bool {
        self.dynamic
            && (section.blocks.is_global() || section.blocks.maybe_has(|v| self.is_dynamic(v)))
    }
    /// Whether the chunk may hold a `dynamic_light` state, whose cells the game asks before the
    /// light engine reads the chunk (`Chunk::dynamic_pending`).
    pub fn holds_dynamic(&self, chunk: &Chunk) -> bool {
        self.dynamic && chunk.sections.iter().any(|s| self.section_holds_dynamic(s))
    }
    /// The cells of `chunk`'s sections that `wanted` takes (by section index) holding a
    /// `dynamic_light` state, with their [`Chunk::dynamic_emission`] key and world position:
    /// those the game asks.
    pub fn dynamic_cells(
        &self,
        chunk: &Chunk,
        wanted: impl Fn(usize) -> bool,
    ) -> Vec<(u32, [i32; 3], u32)> {
        let mut cells = Vec::new();
        for (s, section) in chunk.sections.iter().enumerate() {
            if !wanted(s) || !self.section_holds_dynamic(section) {
                continue;
            }
            for i in 0..4096 {
                let state = section.get(i);
                if self.is_dynamic(state) {
                    let cell = (s as u32) << 12 | i as u32;
                    let pos = [
                        chunk.x * 16 + (i & 15) as i32,
                        chunk.min_y() + (cell >> 8) as i32,
                        chunk.z * 16 + (i >> 4 & 15) as i32,
                    ];
                    cells.push((cell, pos, state));
                }
            }
        }
        cells
    }
}
// Bit-packed BFS coordinates and 6-bit direction mask for `light_chunk`:
// dirs in bits 26..32, y in bits 12..26 (up to 16384), z in bits 6..12, x in bits 0..6.
// Avoids non-power-of-two divisions/modulos (/ 2304, % 2304, / 48, % 48) in `spread`,
// and skips reverse/already-lit directions without extra queue memory.
const Y_SHIFT: u32 = 12;
const Z_SHIFT: u32 = 6;
const DIR_SHIFT: u32 = 26;
const POS_MASK: u32 = (1 << DIR_SHIFT) - 1;
const Y_MASK: u32 = (1 << (DIR_SHIFT - Y_SHIFT)) - 1;
const Y_STEP: u32 = 1 << Y_SHIFT;
const Z_STEP: u32 = 1 << Z_SHIFT;
const X_STEP: u32 = 1;

const DIR_DOWN: u32 = 1 << 0;
const DIR_UP: u32 = 1 << 1;
const DIR_NORTH: u32 = 1 << 2;
const DIR_SOUTH: u32 = 1 << 3;
const DIR_WEST: u32 = 1 << 4;
const DIR_EAST: u32 = 1 << 5;
const ALL_DIRS: u32 = 0x3F;

const DIR_DOWN_BIT: u32 = DIR_DOWN << DIR_SHIFT;
const DIR_UP_BIT: u32 = DIR_UP << DIR_SHIFT;
const DIR_NORTH_BIT: u32 = DIR_NORTH << DIR_SHIFT;
const DIR_SOUTH_BIT: u32 = DIR_SOUTH << DIR_SHIFT;
const DIR_WEST_BIT: u32 = DIR_WEST << DIR_SHIFT;
const DIR_EAST_BIT: u32 = DIR_EAST << DIR_SHIFT;

/// Packed `relight_layer` increase-queue flags: bits 0..6 are propagation
/// directions (`1 << d`), and bit 6 (`FROM_SHAPED`) marks cells that may have
/// a non-empty occlusion shape (`packed >= 16`) so `from_p` is lazily decoded
/// only when needed.
const ALL_DIRS_U8: u8 = 0x3F;
const DIR_DOWN_U8: u8 = 1 << 0;
const DIR_UP_U8: u8 = 1 << 1;
const FROM_SHAPED: u8 = 1 << 6;

#[inline(always)]
const fn pack_pos(x: usize, y: usize, z: usize) -> u32 {
    pack_pos_dir(x, y, z, ALL_DIRS)
}

#[inline(always)]
const fn pack_pos_dir(x: usize, y: usize, z: usize, dirs: u32) -> u32 {
    (dirs << DIR_SHIFT) | ((y as u32) << Y_SHIFT) | ((z as u32) << Z_SHIFT) | (x as u32)
}

/// [`steps_to_inner`] of a column whose chunk is missing: more than any light level.
const NO_COLUMN: u8 = u8::MAX;

/// Horizontal steps from a column of a region `w` wide to the nearest column of its inner chunks
/// (all but the outermost ring), 0 inside them. Every step costs light at least one level, so light
/// of `level` in this column can show in the inner chunks, the only ones that are returned, only
/// while `level` is more than this.
const fn steps_to_inner(x: usize, z: usize, w: usize) -> u8 {
    const fn along(v: usize, w: usize) -> usize {
        16usize.saturating_sub(v) + v.saturating_sub(w - 17)
    }
    (along(x, w) + along(z, w)) as u8
}

pub(crate) struct LightScratch {
    states: Vec<u16>,
    // Same nibbles as the finished column: sky above block.
    light: Vec<u8>,
    /// 14 descending level buckets (index `level - 2` for `level` in `2..=15`), reused across
    /// the independent block-light and sky-light passes.
    buckets: [Vec<u32>; 14],
    /// Per column of the region, its [`steps_to_inner`].
    away: Vec<u8>,
    lowest: Vec<i32>,
    /// Per-chunk, per-section sky-scan metadata (`SECTION_ALL_SKY_TRANSPARENT` /
    /// `SECTION_ANY_SHAPED`), indexed as `chunk_idx * top_section + si`.
    section_flags: Vec<u8>,
    /// What `states_of` keeps between sections.
    section: SectionScratch,
}

impl LightScratch {
    pub(crate) fn new() -> Self {
        Self {
            states: Vec::new(),
            light: Vec::new(),
            buckets: std::array::from_fn(|_| Vec::new()),
            away: vec![NO_COLUMN; W * W],
            lowest: vec![0; W * W],
            section_flags: Vec::new(),
            section: SectionScratch::new(),
        }
    }

    /// Clear buckets and shrink any bucket whose capacity exceeds the retention cap.
    fn clear_queues(&mut self) {
        const MAX_BUCKET_CAPACITY: usize = 8_192;
        for bucket in &mut self.buckets {
            bucket.clear();
            if bucket.capacity() > MAX_BUCKET_CAPACITY {
                bucket.shrink_to(MAX_BUCKET_CAPACITY);
            }
        }
    }
}

/// One section's values mapped to the packed light info, and the palette's
/// info (`states_of`, kept between sections).
struct SectionScratch {
    /// Unpacked `u32` light info for emitting sections; non-emitting sections alias the first
    /// 4,096 `u16` elements via `bytemuck::cast_slice_mut` with zero extra heap allocation.
    stage32: Box<[u32; 4096]>,
    info: Vec<u32>,
    info16: Vec<u16>,
    emit_masks: [u16; 256],
}
impl SectionScratch {
    fn new() -> Self {
        Self {
            stage32: Box::new([0u32; 4096]),
            info: Vec::new(),
            info16: Vec::new(),
            emit_masks: [0u16; 256],
        }
    }
}

/// Lighting scratch (about 3 MiB at 384 blocks) shared by every thread that lights: a job takes one
/// (or makes one) and gives it back. One per thread kept that much on every generation worker for
/// good, though light is a small part of what they do and rarely two of them light at once.
struct ScratchPool {
    kept: Vec<LightScratch>,
    /// The fewest that lay unused at any time since the last trim.
    unused: usize,
    /// Jobs left until the next trim.
    until_trim: u32,
}

static SCRATCH_POOL: std::sync::Mutex<ScratchPool> = std::sync::Mutex::new(ScratchPool::new());

/// After this many jobs the pool frees the scratches that none of them needed: a burst that lights
/// on every worker at once keeps reusing one for each, and the pool shrinks again after it.
const SCRATCH_TRIM_JOBS: u32 = 32;

/// How many scratches the pool keeps at most: one per worker thread (at least 4). `worker_count` is
/// read once and cached.
fn kept_scratch() -> usize {
    horizon_threads::worker_count().max(4)
}

impl ScratchPool {
    const fn new() -> Self {
        Self {
            kept: Vec::new(),
            unused: 0,
            until_trim: SCRATCH_TRIM_JOBS,
        }
    }

    /// Empties the pool and starts its trim count again: the count is of the scratches taken out
    /// here. Returns them, for the caller to drop once the pool is unlocked.
    fn release(&mut self) -> Self {
        std::mem::replace(self, Self::new())
    }

    /// The scratch given back last, whose memory is the likeliest to be in the CPU's cache.
    fn take(&mut self) -> Option<LightScratch> {
        let taken = self.kept.pop();
        self.unused = self.unused.min(self.kept.len());
        taken
    }

    /// Takes a scratch back, unless the pool already keeps [`kept_scratch`]. Returns the ones to
    /// free, for the caller to drop once the pool is unlocked.
    fn give(&mut self, scratch: LightScratch) -> Vec<LightScratch> {
        if self.kept.len() >= kept_scratch() {
            return vec![scratch];
        }
        self.kept.push(scratch);
        self.until_trim -= 1;
        if self.until_trim > 0 {
            return Vec::new();
        }
        // The oldest are at the front: `take` never reached them.
        let spare = self.kept.drain(..self.unused).collect();
        self.unused = self.kept.len();
        self.until_trim = SCRATCH_TRIM_JOBS;
        spare
    }
}

fn scratch_pool() -> std::sync::MutexGuard<'static, ScratchPool> {
    SCRATCH_POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `light` with a scratch from the pool, or a new one.
pub(crate) fn with_scratch<T>(light: impl FnOnce(&mut LightScratch) -> T) -> T {
    let taken = scratch_pool().take();
    let mut scratch = taken.unwrap_or_else(LightScratch::new);
    let lit = light(&mut scratch);
    let spare = scratch_pool().give(scratch);
    drop(spare);
    lit
}

/// Frees the pooled scratch, once the streaming workers have had nothing to
/// do for a while (`jobs::Source::all_idle`): a full pool is about 36 MiB on
/// twelve threads, and a loaded view lights nothing new until the player
/// moves on. The next job builds one again.
pub fn release_scratch() {
    let pool = scratch_pool().release();
    drop(pool);
    let _ = RELIGHT_SCRATCH.try_with(|cell| {
        if let Ok(mut scratch) = cell.try_borrow_mut() {
            *scratch = RelightScratch::new();
        }
    });
}

thread_local! {
    static RELIGHT_SCRATCH: RefCell<RelightScratch> = RefCell::new(RelightScratch::new());
}

struct RegionScratch {
    slots: Vec<Slot>,
    index: FxHashMap<Pos, u32>,
}

impl RegionScratch {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: FxHashMap::default(),
        }
    }

    fn clear(&mut self) {
        const MAX_SLOTS_CAPACITY: usize = 256;
        const MAX_INDEX_CAPACITY: usize = 512;
        self.slots.clear();
        if self.slots.capacity() > MAX_SLOTS_CAPACITY {
            self.slots.shrink_to(MAX_SLOTS_CAPACITY);
        }
        self.index.clear();
        if self.index.capacity() > MAX_INDEX_CAPACITY {
            self.index.shrink_to(MAX_INDEX_CAPACITY);
        }
    }
}

#[derive(Clone, Copy)]
struct IncreaseEntry {
    pos: Pos,
    flags: u8,
}

impl IncreaseEntry {
    #[inline(always)]
    const fn new(pos: Pos, flags: u8) -> Self {
        Self { pos, flags }
    }
}

struct RelightQueues {
    decrease: VecDeque<(Pos, u8)>,
    cleared: Vec<Pos>,
    /// 14 descending level buckets (index `level - 2` for `level` in `2..=15`).
    increase: [Vec<IncreaseEntry>; 14],
    sources: FxHashMap<(i32, i32), i32>,
}

impl RelightQueues {
    fn new() -> Self {
        Self {
            decrease: VecDeque::new(),
            cleared: Vec::new(),
            increase: std::array::from_fn(|_| Vec::new()),
            sources: FxHashMap::default(),
        }
    }

    fn clear(&mut self) {
        const MAX_CAPACITY: usize = 16_384;
        const MAX_BUCKET_CAPACITY: usize = 4_096;
        self.decrease.clear();
        if self.decrease.capacity() > MAX_CAPACITY {
            self.decrease.shrink_to(MAX_CAPACITY);
        }
        self.cleared.clear();
        if self.cleared.capacity() > MAX_CAPACITY {
            self.cleared.shrink_to(MAX_CAPACITY);
        }
        for bucket in &mut self.increase {
            bucket.clear();
            if bucket.capacity() > MAX_BUCKET_CAPACITY {
                bucket.shrink_to(MAX_BUCKET_CAPACITY);
            }
        }
        self.sources.clear();
        if self.sources.capacity() > MAX_CAPACITY {
            self.sources.shrink_to(MAX_CAPACITY);
        }
    }
}

struct RelightScratch {
    region: RegionScratch,
    queues: RelightQueues,
    sky_seeds: Vec<Pos>,
}

impl RelightScratch {
    fn new() -> Self {
        Self {
            region: RegionScratch::new(),
            queues: RelightQueues::new(),
            sky_seeds: Vec::new(),
        }
    }

    fn clear(&mut self) {
        const MAX_CAPACITY: usize = 16_384;
        self.region.clear();
        self.queues.clear();
        self.sky_seeds.clear();
        if self.sky_seeds.capacity() > MAX_CAPACITY {
            self.sky_seeds.shrink_to(MAX_CAPACITY);
        }
    }
}

/// Where a section sits in the region, and its chunk's `dynamic_light` answers.
#[derive(Clone, Copy)]
struct At<'a> {
    x: usize,
    y: usize,
    z: usize,
    /// The region's width.
    w: usize,
    dynamic: &'a FxHashMap<u32, u8>,
}
impl At<'_> {
    /// The region index of the section's row `row` (`ly << 4 | lz`), the
    /// start of a run of 16 cells along x.
    #[inline]
    fn row(self, row: usize) -> usize {
        (self.y + (row >> 4)) * (self.w * self.w) + (self.z + (row & 15)) * self.w + self.x
    }
    /// What the section's cell `i` (`y << 8 | z << 4 | x`) of packed `info` emits: its state's
    /// light, or a `dynamic_light` state's stored answer (`Chunk::dynamic_emission`).
    #[inline]
    fn emission(self, info: u32, i: usize) -> u8 {
        let own = ((info >> 16) & 15) as u8;
        if info & DYNAMIC == 0 {
            return own;
        }
        let cell = ((self.y >> 4) as u32) << 12 | i as u32;
        self.dynamic.get(&cell).copied().unwrap_or(own)
    }
}

/// Whether the light source at cell `i` of a section (unpacked `info` of all its cells) cannot raise
/// any of its six neighbours, so the flood need not visit it: each one, by its own light alone,
/// already fails the flood's `level > cur + damp`, and the flood only ever raises `cur`. Face shapes
/// can only block more. Brighter light that reaches the source later queues it again at that level.
/// False on the section's faces, where a neighbour is outside `info`.
#[inline]
fn is_buried_source(info: &[u32; 4096], i: usize, level: u8) -> bool {
    let inside = |v: usize| (1..15).contains(&v);
    if !(inside(i & 15) && inside((i >> 4) & 15) && inside(i >> 8)) {
        return false;
    }
    let holds = |q: usize| {
        let info = info[q];
        // What a `dynamic_light` neighbour emits is its chunk's to say: count on none.
        let own = if info & DYNAMIC == 0 {
            (info >> 16) & 15
        } else {
            0
        };
        own + (info & 15).max(1) >= u32::from(level)
    };
    // Up first: a lava pool's surface is open there.
    holds(i + 256)
        && holds(i - 256)
        && holds(i - 16)
        && holds(i + 16)
        && holds(i - 1)
        && holds(i + 1)
}

/// Copy one section's block states into the region's `states` as the packed
/// light info `light_chunk` floods over, write the light its cells emit to the
/// block nibble of `light`, seed `buckets` with those that can raise a
/// neighbour ([`is_buried_source`]), and return the section's
/// sky-scan flags (`SECTION_ALL_SKY_TRANSPARENT` / `SECTION_ANY_SHAPED`).
/// The values are mapped to that info in one pass over the section's packed
/// storage into `stage` (index order), then copied a row of 16 along x at a
/// time: the region's rows are wider, so the two cannot be one.
fn states_of(
    section: &Section,
    tables: &LightTables,
    at: At,
    states: &mut [u16],
    light: &mut [u8],
    buckets: &mut [Vec<u32>; 14],
    scratch: &mut SectionScratch,
    isa: horizon_simd::Isa,
) -> u8 {
    if section.blocks.bits() == 0 {
        // A section of one state (the caller has skipped the air ones): a row
        // of the region is that state's info.
        let info = tables.info[section.blocks.get(0) as usize];
        let low16 = info as u16;
        let flags = if low16 == 0 {
            horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
        } else if (low16 & 0xFFF0) != 0 {
            horizon_simd::light::SECTION_ANY_SHAPED
        } else {
            0
        };
        // Without `dynamic_light` every cell emits the state's own light, so
        // a row fills at once instead of asking per cell; a dynamic state's
        // cells can differ, so those still go through `at.emission`.
        let uniform_emission =
            (info > 0xFFFF && info & DYNAMIC == 0).then_some(((info >> 16) & 15) as u8);
        for ly in 0..16 {
            let mut p = at.row(ly << 4);
            let y = at.y + ly;
            for lz in 0..16 {
                let z = at.z + lz;
                states[p..p + 16].fill(low16);
                if let Some(em) = uniform_emission {
                    light[p..p + 16].fill(em);
                    if em > 1 {
                        // Cells inside the section have only equal sources around them, and
                        // raise none: a row away from its faces seeds just its two ends.
                        let inner = (1..15).contains(&ly) && (1..15).contains(&lz);
                        for x in (0..16).step_by(if inner { 15 } else { 1 }) {
                            buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                        }
                    }
                } else if info > 0xFFFF {
                    for x in 0..16 {
                        let em = at.emission(info, ly << 8 | lz << 4 | x).min(15);
                        light[p + x] = em;
                        if em > 1 {
                            buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                        }
                    }
                }
                p += at.w;
            }
        }
        return flags;
    }
    // The info of the ids the section stores: a list palette's ids are mapped
    // once, a global palette's are state ids, which `tables.info` holds. Only
    // a section whose palette emits light (an info's high bits, `dynamic_light`
    // states included) needs the emission of each cell; non-emitting list-palette
    // sections unpack directly into `u16` via `unpack_ids_mapped_u16`.
    let (emits, flags, list_palette) = match section.blocks.palette() {
        Some(list) => {
            // One pass over the palette fills the `u16` map (used by the common
            // non-emitting path), the emits flag, and the per-section sky-scan
            // flags (`all_sky_transparent` and `any_shaped`).
            scratch.info16.clear();
            scratch.info16.resize(list.len(), 0);
            let mut emits = false;
            let mut low16_or = 0u16;
            for (info16, &id) in scratch.info16.iter_mut().zip(list.iter()) {
                let cell_info = tables.info[id as usize];
                let low16 = cell_info as u16;
                *info16 = low16;
                emits |= cell_info > 0xFFFF;
                low16_or |= low16;
            }
            let flags = if low16_or == 0 {
                horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
            } else if (low16_or & 0xFFF0) != 0 {
                horizon_simd::light::SECTION_ANY_SHAPED
            } else {
                0
            };
            (emits, flags, Some(list))
        }
        None => (true, horizon_simd::light::SECTION_ANY_SHAPED, None),
    };
    if emits {
        let info = match list_palette {
            Some(list) => {
                scratch.info.clear();
                scratch.info.resize(list.len(), 0);
                for (info32, &id) in scratch.info.iter_mut().zip(list.iter()) {
                    *info32 = tables.info[id as usize];
                }
                &scratch.info[..]
            }
            None => &tables.info[..],
        };
        section
            .blocks
            .unpack_ids_mapped_u32(&mut scratch.stage32[..], info);
        let any_emit = horizon_simd::light::scatter_narrow_section_u32_to_u16_with_isa(
            &scratch.stage32,
            states,
            horizon_simd::light::SectionOrigin {
                region_w: at.w,
                x_base: at.x,
                y_base: at.y,
                z_base: at.z,
            },
            &mut scratch.emit_masks,
            isa,
        );
        if any_emit {
            for (row_idx, &mask) in scratch.emit_masks.iter().enumerate() {
                let mut m = mask;
                if m == 0 {
                    continue;
                }
                let ly = row_idx >> 4;
                let lz = row_idx & 15;
                let p = at.row(row_idx);
                let y = at.y + ly;
                let z = at.z + lz;
                let base_i = row_idx << 4;
                while m != 0 {
                    let x = m.trailing_zeros() as usize;
                    let cell_info = scratch.stage32[base_i + x];
                    let em = at.emission(cell_info, base_i + x).min(15);
                    light[p + x] = em;
                    if em > 1 && !is_buried_source(&scratch.stage32, base_i + x, em) {
                        buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                    }
                    m &= m - 1;
                }
            }
        }
        return flags;
    }
    if flags == horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT {
        // Every entry in this non-emitting palette has zero dampening and empty
        // occlusion faces (e.g. air + grass/flowers): skip unpacking completely.
        for ly in 0..16 {
            let mut p = at.row(ly << 4);
            for _ in 0..16 {
                states[p..p + 16].fill(0);
                p += at.w;
            }
        }
        return flags;
    }
    let stage16 = &mut bytemuck::cast_slice_mut::<u32, u16>(&mut scratch.stage32[..])[..4096];
    section
        .blocks
        .unpack_ids_mapped_u16(stage16, &scratch.info16);
    for ly in 0..16 {
        let mut p = at.row(ly << 4);
        let (rows, _) = stage16[(ly << 8)..(ly << 8) + 256].as_chunks::<16>();
        for row in rows {
            states[p..p + 16].copy_from_slice(row);
            p += at.w;
        }
    }
    flags
}

/// `region[dz][dx]` holds the chunks around the centre (index 1,1).
/// `sky` is false in dimensions without skylight (the Nether).
pub fn light_chunk(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
) -> Vec<Light> {
    with_scratch(|scratch| {
        light_chunk_with_scratch(
            region,
            tables,
            sky_light,
            scratch,
            horizon_simd::Isa::detect(),
        )
    })
}

pub(crate) fn light_chunk_with_scratch(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
    scratch: &mut LightScratch,
    isa: horizon_simd::Isa,
) -> Vec<Light> {
    let [lit] = light_chunks_with_scratch(region, tables, sky_light, scratch, isa);
    lit
}

/// The light of the `CHUNKS` inner chunks of `region`, row by row: all of its `N` by `N` but the
/// outermost ring. A larger square reads and floods the ground its chunks share once.
pub(crate) fn light_chunks_with_scratch<const N: usize, const CHUNKS: usize>(
    region: &[[Option<&Chunk>; N]; N],
    tables: &LightTables,
    sky_light: bool,
    scratch: &mut LightScratch,
    isa: horizon_simd::Isa,
) -> [Vec<Light>; CHUNKS] {
    const {
        // Positions are packed with six bits along x and z.
        assert!(N >= 3 && N * 16 <= 64 && (N - 2) * (N - 2) == CHUNKS);
    }
    let w = N * 16;
    let sections = region[1][1].expect("centre chunk").sections.len();
    // Highest occupied section per chunk bounds both block unpack and sky raycast.
    let mut chunk_top = [[0usize; N]; N];
    let mut top_section = 0;
    let mut all_present = true;
    for (dz, row) in region.iter().enumerate() {
        for (dx, chunk) in row.iter().enumerate() {
            let Some(chunk) = chunk else {
                all_present = false;
                continue;
            };
            let mut ct = 0;
            for (i, s) in chunk.sections.iter().enumerate().rev() {
                if !s.is_uniform(0) {
                    ct = i + 1;
                    break;
                }
            }
            chunk_top[dz][dx] = ct;
            top_section = top_section.max(ct);
        }
    }
    // One extra section above the highest occupied one: block light rises
    // up to 14 blocks into it (sky light there is always 15).
    let h = ((top_section + 1) * 16).min(sections * 16);
    let total = w * w * h;
    debug_assert!(h <= (1 << (DIR_SHIFT - Y_SHIFT)));

    // Heights vary by whole sections. Growing geometrically for one taller
    // neighbour can leave nearly twice the region in every pooled scratch.
    // `states_of` below writes every cell of the sections it visits, and the
    // ranges it skips (above a chunk's top section, a missing chunk's
    // columns, uniform-air sections) are cleared explicitly there, so the
    // pooled states are not cleared whole: growing only zeroes the new tail.
    if scratch.states.capacity() < total {
        scratch.states.reserve_exact(total - scratch.states.len());
    }
    scratch.states.resize(total, 0);
    scratch.light.clear();
    scratch.light.reserve_exact(total);
    scratch.light.resize(total, 0);
    scratch.section_flags.clear();
    scratch.section_flags.resize(
        N * N * top_section,
        horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT,
    );
    scratch.clear_queues();

    {
        let states = &mut scratch.states[..total];
        let light = &mut scratch.light[..total];
        let buckets = &mut scratch.buckets;
        let section_flags = &mut scratch.section_flags[..N * N * top_section];
        let section_scratch = &mut scratch.section;

        for (dz, row) in region.iter().enumerate() {
            let z_base = dz * 16;
            for (dx, chunk) in row.iter().enumerate() {
                let x_base = dx * 16;
                let chunk_idx = dz * N + dx;
                let ct = chunk_top[dz][dx];
                // Above this chunk's top section (every column of a missing
                // chunk, whose top is 0) nothing visits the cells, so they
                // are cleared here instead of in the pooled states above.
                for y in ct * 16..h {
                    let y_off = y * (w * w);
                    for lz in 0..16 {
                        let row_start = y_off + (z_base + lz) * w + x_base;
                        states[row_start..row_start + 16].fill(0);
                    }
                }
                let Some(chunk) = chunk else { continue };
                let chunk_flags =
                    &mut section_flags[chunk_idx * top_section..(chunk_idx + 1) * top_section];
                for (si, section) in chunk.sections.iter().enumerate().take(ct) {
                    let at = At {
                        x: x_base,
                        y: si * 16,
                        z: z_base,
                        w,
                        dynamic: &chunk.dynamic_emission,
                    };
                    if section.is_uniform(0) {
                        for ly in 0..16 {
                            let mut p = at.row(ly << 4);
                            for _ in 0..16 {
                                states[p..p + 16].fill(0);
                                p += w;
                            }
                        }
                        chunk_flags[si] = horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT;
                        continue;
                    }
                    let flags = states_of(
                        section,
                        tables,
                        at,
                        states,
                        light,
                        buckets,
                        section_scratch,
                        isa,
                    );
                    #[cfg(debug_assertions)]
                    {
                        let mut actual_or = 0u16;
                        for ly in 0..16 {
                            let mut p = at.row(ly << 4);
                            for _ in 0..16 {
                                for &s in &states[p..p + 16] {
                                    actual_or |= s;
                                }
                                p += w;
                            }
                        }
                        if (flags & horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT) != 0 {
                            debug_assert_eq!(actual_or, 0);
                        }
                        if (flags & horizon_simd::light::SECTION_ANY_SHAPED) == 0 {
                            debug_assert_eq!(actual_or & 0xFFF0, 0);
                        }
                    }
                    chunk_flags[si] = flags;
                }
            }
        }
    }

    // Columns of missing neighbour chunks neither hold nor pass light.
    scratch.away.resize(w * w, NO_COLUMN);
    for z in 0..w {
        for x in 0..w {
            scratch.away[z * w + x] = if region[z / 16][x / 16].is_some() {
                steps_to_inner(x, z, w)
            } else {
                NO_COLUMN
            };
        }
    }

    let states = &scratch.states[..total];
    let light = &mut scratch.light[..total];
    let buckets = &mut scratch.buckets;
    let away = &scratch.away[..w * w];
    let block_masks = &tables.block_masks;
    let types = tables.types;

    // 14-bucket descending BFS (levels 15 down to 2): every cell is expanded
    // at most once at its final light level, eliminating FIFO re-visits.
    // Specialized on `SHIFT` (`0` for block light while high nibble is zero,
    // `4` for sky light) so nibble shifts and masks are compile-time constants.
    // Light too weak to still reach the inner chunks (`steps_to_inner`) is not
    // followed, so cells of the outer chunks can end darker than they really are.
    #[inline]
    fn spread_pass<const SHIFT: u32, const N: usize>(
        light: &mut [u8],
        buckets: &mut [Vec<u32>; 14],
        states: &[u16],
        away: &[u8],
        block_masks: &[u8],
        types: usize,
        h: usize,
    ) {
        let w = N * 16;
        for b in (0..14).rev() {
            let level = (b + 2) as u8;
            let min_threshold = level - 1;
            let (lower, rest) = buckets.split_at_mut(b);
            for &entry in &rest[0] {
                let x = (entry & 63) as usize;
                let z = ((entry >> Z_SHIFT) & 63) as usize;
                let y = ((entry >> Y_SHIFT) & Y_MASK) as usize;
                let col = z * w + x;
                let own_away = away[col];
                if level <= own_away {
                    continue;
                }
                let p = y * (w * w) + col;
                if light[p] >> SHIFT != level {
                    continue;
                }
                let from = states[p];
                let from_row = (from >> 4) as usize * types;

                // Neighbours by linear offset; `away` only depends on the
                // column, and the axis bounds rule out wrapping. A neighbour
                // gets `min_threshold` at most, and a missing chunk's columns
                // are further away than any level. Each pushed
                // neighbour clears the reverse direction `d ^ 1` since `p`
                // already holds `level > new_level` and can never be raised.
                macro_rules! step_neighbour {
                    ($d:expr, $q:expr, $away:expr, $next_pos:expr) => {{
                        let next_away = $away;
                        let q = $q;
                        if min_threshold > next_away && light[q] >> SHIFT < min_threshold {
                            let cur = light[q] >> SHIFT;
                            let to = states[q];
                            let damp = (to & 0xF).max(1) as u8;
                            if level > cur + damp {
                                let new_level = level - damp;
                                if (from | to) < 16
                                    || block_masks[from_row + (to >> 4) as usize] & (1 << $d) == 0
                                {
                                    light[q] = if SHIFT == 0 {
                                        new_level
                                    } else {
                                        (light[q] & 0x0F) | (new_level << 4)
                                    };
                                    if new_level > next_away.max(1) {
                                        const NEXT_DIRS: u32 =
                                            (ALL_DIRS & !(1u32 << ($d ^ 1))) << DIR_SHIFT;
                                        lower[(new_level - 2) as usize].push(NEXT_DIRS | $next_pos);
                                    }
                                }
                            }
                        }
                    }};
                }
                if entry & DIR_DOWN_BIT != 0 && y > 0 {
                    step_neighbour!(0, p - w * w, own_away, (entry & POS_MASK) - Y_STEP);
                }
                if entry & DIR_UP_BIT != 0 && y + 1 < h {
                    step_neighbour!(1, p + w * w, own_away, (entry & POS_MASK) + Y_STEP);
                }
                if entry & DIR_NORTH_BIT != 0 && z > 0 {
                    step_neighbour!(2, p - w, away[col - w], (entry & POS_MASK) - Z_STEP);
                }
                if entry & DIR_SOUTH_BIT != 0 && z + 1 < w {
                    step_neighbour!(3, p + w, away[col + w], (entry & POS_MASK) + Z_STEP);
                }
                if entry & DIR_WEST_BIT != 0 && x > 0 {
                    step_neighbour!(4, p - 1, away[col - 1], (entry & POS_MASK) - X_STEP);
                }
                if entry & DIR_EAST_BIT != 0 && x + 1 < w {
                    step_neighbour!(5, p + 1, away[col + 1], (entry & POS_MASK) + X_STEP);
                }
            }
            rest[0].clear();
        }
    }

    // Flood block light while the high nibble is zero. Sky light then
    // reuses the same buckets and preserves the completed low nibble.
    if buckets.iter().any(|b| !b.is_empty()) {
        spread_pass::<0, N>(light, buckets, states, away, block_masks, types, h);
    }

    if sky_light && h > 0 {
        scratch.lowest.resize(w * w, 0);
        let lowest = &mut scratch.lowest[..w * w];
        let section_flags = &scratch.section_flags[..N * N * top_section];
        let down_bit = 1u8 << (Direction::Down as usize);
        let mut max_lowest = 0usize;
        let top_y = (top_section * 16).min(h - 1);
        if all_present {
            horizon_simd::light::or_byte_slice_with_isa(
                &mut light[top_y * (w * w)..h * (w * w)],
                0xF0,
                isa,
            );
        }
        for (dz, row) in region.iter().enumerate() {
            let z_base = dz * 16;
            for (dx, chunk) in row.iter().enumerate() {
                let x_base = dx * 16;
                if chunk.is_none() {
                    for lz in 0..16 {
                        let start = (z_base + lz) * w + x_base;
                        lowest[start..start + 16].fill(0);
                    }
                    continue;
                }
                let chunk_idx = dz * N + dx;
                // Above `chunk_top[c] * 16` every block in this chunk is uniform air
                // (`states == 0`), so sky passes unoccluded down to `start_y` (keeping the
                // boundary check against `start_y - 1` for upward-occluding top-of-section blocks).
                let start_y = (chunk_top[dz][dx] * 16).min(h - 1);
                let fill_end = if all_present { top_y } else { h };
                let origin = horizon_simd::light::ChunkOrigin {
                    region_w: w,
                    x_base,
                    z_base,
                };
                if start_y < fill_end {
                    horizon_simd::light::or_chunk_layers_16x16_with_isa(
                        light,
                        origin,
                        start_y..fill_end,
                        0xF0,
                        isa,
                    );
                }
                let chunk_flags =
                    &section_flags[chunk_idx * top_section..(chunk_idx + 1) * top_section];
                max_lowest = max_lowest.max(horizon_simd::light::scan_sky_chunk_16x16_with_isa(
                    states,
                    light,
                    lowest,
                    horizon_simd::light::SkyScanRegion {
                        origin,
                        start_y,
                        section_flags: chunk_flags,
                    },
                    horizon_simd::light::SkyTables {
                        block_masks,
                        types,
                        down_bit,
                    },
                    isa,
                ));
            }
        }

        if max_lowest > 0 {
            {
                let sky_top = &mut buckets[13];
                for z in 0..w {
                    for x in 0..w {
                        let col = z * w + x;
                        // Missing, or too far for full sky light to reach the centre.
                        if away[col] >= 15 {
                            continue;
                        }
                        let own = lowest[col] as usize;
                        // Missing chunks have `lowest == 0`, so absent neighbours never
                        // exceed `own` and need no `away` check here.
                        let low_w = if x > 0 { lowest[col - 1] as usize } else { 0 };
                        let low_e = if x + 1 < w {
                            lowest[col + 1] as usize
                        } else {
                            0
                        };
                        let low_n = if z > 0 { lowest[col - w] as usize } else { 0 };
                        let low_s = if z + 1 < w {
                            lowest[col + w] as usize
                        } else {
                            0
                        };
                        let deepest = own.max(low_w).max(low_e).max(low_n).max(low_s);
                        // Seed propagation from source cells that border darker cells,
                        // encoding only directions that can actually raise a neighbour:
                        // `Up` is already 15, `Down` only applies at `y == own > 0`
                        // when the block below accepts light, and horizontal directions
                        // only apply where `y < lowest[neigh]`.
                        if deepest > own {
                            let end = deepest.min(h);
                            let mut down_bit =
                                if own > 0 && (states[own * (w * w) + col - (w * w)] & 0xF) < 15 {
                                    DIR_DOWN_BIT
                                } else {
                                    0
                                };
                            let mut pos =
                                ((own as u32) << Y_SHIFT) | ((z as u32) << Z_SHIFT) | (x as u32);
                            for y in own..end {
                                let mut entry = pos | down_bit;
                                down_bit = 0;
                                if y < low_n {
                                    entry |= DIR_NORTH_BIT;
                                }
                                if y < low_s {
                                    entry |= DIR_SOUTH_BIT;
                                }
                                if y < low_w {
                                    entry |= DIR_WEST_BIT;
                                }
                                if y < low_e {
                                    entry |= DIR_EAST_BIT;
                                }
                                sky_top.push(entry);
                                pos += Y_STEP;
                            }
                        } else if own > 0 {
                            // Flat column: can only propagate straight down if the block below
                            // accepts light (dampening < 15 and unblocked downward face).
                            let p = own * (w * w) + col;
                            let below = states[p - (w * w)];
                            if (below & 0xF) < 15 {
                                let from = states[p];
                                if (from | below) < 16
                                    || !tables.packed_blocked(from, below, Direction::Down as usize)
                                {
                                    sky_top.push(pack_pos_dir(x, own, z, DIR_DOWN));
                                }
                            }
                        }
                    }
                }
            }
            if !buckets[13].is_empty() {
                spread_pass::<4, N>(light, buckets, states, away, block_masks, types, h);
            }
        }
    }

    let result = std::array::from_fn(|i| {
        let (dx, dz) = (i % (N - 2) + 1, i / (N - 2) + 1);
        pack_lighting(sections, h, light, sky_light, w, dz * 16 * w + dx * 16)
    });
    scratch.clear_queues();
    result
}

/// Extract just the light of the column whose lowest corner is at `corner` in a region `w` wide
/// (`sections` of it); never copy worker snapshot sections.
fn pack_lighting(
    sections: usize,
    h: usize,
    light: &[u8],
    sky_light: bool,
    w: usize,
    corner: usize,
) -> Vec<Light> {
    let open = if sky_light { 0xF0 } else { 0x00 };
    let mut sky_rows = [0u64; 256];
    let mut block_rows = [0u64; 256];
    (0..sections)
        .map(|si| {
            let y0 = si * 16;
            if y0 >= h {
                return Light::Uniform(open);
            }
            let valid_y = (h - y0).min(16);
            let base = y0 * (w * w) + corner;
            let kind = horizon_simd::nibble::classify_and_pack_strided_section(
                light,
                base,
                w * w,
                w,
                valid_y,
                open,
                &mut sky_rows,
                &mut block_rows,
            );
            match (kind.sky_varies, kind.block_varies) {
                (false, false) => Light::Uniform(kind.first),
                (true, false) => Light::Sky(
                    crate::chunk::NibbleRows::from_rows(&sky_rows),
                    kind.first & 15,
                ),
                (false, true) => Light::Block(
                    crate::chunk::NibbleRows::from_rows(&block_rows),
                    kind.first >> 4,
                ),
                (true, true) => Light::Full(Box::new(crate::chunk::FullLight {
                    sky: crate::chunk::NibbleRows::from_rows(&sky_rows),
                    block: crate::chunk::NibbleRows::from_rows(&block_rows),
                })),
            }
        })
        .collect()
}

/// Move a worker's light into current sections, preserving later block/biome
/// edits and immutable snapshots retained by other workers.
pub fn apply_lighting(chunk: &mut Chunk, lights: Vec<Light>) {
    for (section, light) in chunk.sections.iter_mut().zip(lights) {
        // A shared section already lit so stays as it is.
        if let (Light::Uniform(a), Light::Uniform(b)) = (&section.light, &light)
            && a == b
        {
            continue;
        }
        Arc::make_mut(section).light = light;
    }
    crate::chunk::share_uniform(&mut chunk.sections);
}

/// `apply_lighting` for a chunk lit before: writes only the sections whose
/// light changed and adds the cells that changed to `changed`.
pub fn apply_relighting(chunk: &mut Chunk, lights: Vec<Light>, changed: &mut LightChanges) {
    changed.keyed(chunk.layout());
    for (sy, (section, light)) in chunk.sections.iter_mut().zip(lights).enumerate() {
        let old = &section.light;
        let classes = match (old, &light) {
            (Light::Uniform(a), Light::Uniform(b)) if a == b => continue,
            // (most sections of a chunk relit for a neighbour's edit keep their light: the forms are
            // canonical, so one comparison of the storage)
            _ if old.same_as(&light) => continue,
            _ => LightChanges::classes_differing(&old.to_array(), &light.to_array()),
        };
        if classes != 0 {
            changed.add((chunk.x, sy as i32, chunk.z), classes);
            Arc::make_mut(section).light = light;
        }
    }
}

/// `DataLayer.get`: the nibble at index `i` (`y << 8 | z << 4 | x`), low first.
#[inline]
fn nibble(layer: &[u8], i: usize) -> u8 {
    (layer[i >> 1] >> ((i & 1) * 4)) & 15
}

/// Whether `Section::compact` would collapse non-minimal block or biome storage.
#[inline]
fn section_needs_compact(section: &Section) -> bool {
    (section.blocks.bits() != 0 && section.blocks.uniform().is_some())
        || (section.biomes.bits() != 0 && section.biomes.uniform().is_some())
}

/// Exact variant-and-payload equality between two already-compact `Light` values.
#[inline]
fn light_exact_eq(a: &Light, b: &Light) -> bool {
    match (a, b) {
        (Light::Uniform(x), Light::Uniform(y)) => x == y,
        (Light::Sky(a, x), Light::Sky(b, y)) | (Light::Block(a, x), Light::Block(b, y)) => {
            x == y && a == b
        }
        (Light::Full(a), Light::Full(b)) => a == b,
        _ => false,
    }
}

/// A column's light as vanilla stores it, two DataLayers per section (sky,
/// block; `layers[i]` for section `i`, `None` where no layer is stored), into
/// the sections' packed light, which then needs no light job. A missing sky
/// layer repeats the bottom layer of the nearest stored one above it, and
/// `above` (per `z << 4 | x`) above the highest
/// (`SkyLightSectionStorage.getLightValue`); a missing block layer is dark.
pub fn light_from_layers<L: AsRef<[u8]>>(
    chunk: &mut Chunk,
    layers: &[(Option<L>, Option<L>)],
    mut above: [u8; 256],
    sky_light: bool,
) {
    let sections = chunk.sections.len();
    for (si, (sky, block)) in layers.iter().enumerate().take(sections).rev() {
        let sky = sky.as_ref().filter(|_| sky_light);
        if sky.is_none() && block.is_none() && above.iter().all(|&v| v == above[0]) {
            let target = above[0] << 4;
            let current = &chunk.sections[si];
            if matches!(current.light, Light::Uniform(v) if v == target)
                && !section_needs_compact(current)
            {
                continue;
            }
            let section = Arc::make_mut(&mut chunk.sections[si]);
            section.light = Light::Uniform(target);
            section.compact();
            continue;
        }
        if let Some(sky) = sky
            && block.is_none()
            && sky.as_ref().len() == 2048
        {
            let slice = sky.as_ref();
            for (i, a) in above.iter_mut().enumerate() {
                *a = nibble(slice, i);
            }
            let first = slice[0];
            if first & 15 == first >> 4 && slice.iter().all(|&b| b == first) {
                let target = (first & 15) << 4;
                let current = &chunk.sections[si];
                if matches!(current.light, Light::Uniform(v) if v == target)
                    && !section_needs_compact(current)
                {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[si]);
                section.light = Light::Uniform(target);
                section.compact();
            } else {
                let layer: &[u8; 2048] = slice.try_into().expect("checked 2048 bytes");
                let current = &chunk.sections[si];
                if matches!(&current.light, Light::Sky(rows, 0) if {
                    let mut buf = [0u8; 2048];
                    rows.write_layer(&mut buf);
                    &buf[..] == slice
                }) && !section_needs_compact(current)
                {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[si]);
                section.light = Light::Sky(crate::chunk::NibbleRows::from_layer(layer), 0);
                section.compact();
            }
            continue;
        }
        let mut data = [0u8; 4096];
        let sky_arr: Option<&[u8; 2048]> = sky.and_then(|s| s.as_ref().try_into().ok());
        let blk_arr: Option<&[u8; 2048]> = block.as_ref().and_then(|b| b.as_ref().try_into().ok());
        match (sky_arr, blk_arr) {
            (Some(s), Some(b)) => {
                horizon_simd::nibble::merge_nibble_layers(s, b, &mut data);
            }
            (None, Some(b)) if sky.is_none() => {
                let mut sky_layer = [0u8; 2048];
                let mut plane = [0u8; 128];
                for (dst, pair) in plane.iter_mut().zip(above.as_chunks::<2>().0) {
                    *dst = (pair[0] & 15) | ((pair[1] & 15) << 4);
                }
                for chunk in sky_layer.as_chunks_mut::<128>().0 {
                    *chunk = plane;
                }
                horizon_simd::nibble::merge_nibble_layers(&sky_layer, b, &mut data);
            }
            (None, None) if sky.is_none() && block.is_none() => {
                let mut plane = [0u8; 256];
                for (dst, &a) in plane.iter_mut().zip(&above) {
                    *dst = a << 4;
                }
                for chunk in data.as_chunks_mut::<256>().0 {
                    *chunk = plane;
                }
            }
            _ => {
                for (i, packed) in data.iter_mut().enumerate() {
                    let s = sky.map_or(above[i & 255], |a| nibble(a.as_ref(), i));
                    let b = block.as_ref().map_or(0, |a| nibble(a.as_ref(), i));
                    *packed = s << 4 | b;
                }
            }
        }
        for (a, &d) in above.iter_mut().zip(&data[..256]) {
            *a = d >> 4;
        }
        let new_light = Light::from_slice(&data);
        let current = &chunk.sections[si];
        if light_exact_eq(&current.light, &new_light) && !section_needs_compact(current) {
            continue;
        }
        let section = Arc::make_mut(&mut chunk.sections[si]);
        section.light = new_light;
        section.compact();
    }
    crate::chunk::share_uniform(&mut chunk.sections);
    chunk.lit = true;
    chunk.light_loaded = true;
}

/// A light update's layers (`LevelLightEngine.queueSectionData`): each one
/// given replaces that kind of light in its section, the other kind stays.
/// Returns the sections whose light changed.
pub fn update_light_layers<L: AsRef<[u8]>>(
    chunk: &mut Chunk,
    layers: &[(Option<L>, Option<L>)],
    sky_light: bool,
) -> Vec<usize> {
    let mut changed = Vec::new();
    for (si, ((sky, block), section)) in layers.iter().zip(&mut chunk.sections).enumerate() {
        let sky = sky.as_ref().filter(|_| sky_light);
        let sky = changed_layer(&section.light, sky, true);
        let block = changed_layer(&section.light, block.as_ref(), false);
        if sky.is_none() && block.is_none() {
            continue;
        }
        let section = Arc::make_mut(section);
        let old = std::mem::replace(&mut section.light, Light::Uniform(0));
        section.light = replace_layers(old, sky, block);
        section.compact();
        changed.push(si);
    }
    changed
}

enum LightLayer {
    Uniform(u8),
    Rows(NibbleRows),
}

impl LightLayer {
    fn compact(self) -> Self {
        if let Self::Rows(rows) = &self
            && let Some(v) = rows.uniform()
        {
            return Self::Uniform(v);
        }
        self
    }
}

fn layer_is_uniform(layer: &[u8; 2048], value: u8) -> bool {
    let pattern = [value | (value << 4); 32];
    layer.as_chunks::<32>().0.iter().all(|row| *row == pattern)
}

fn changed_layer<L: AsRef<[u8]>>(
    light: &Light,
    layer: Option<&L>,
    sky: bool,
) -> Option<LightLayer> {
    // Padded layers historically use the first 2048 bytes. Short layers fail
    // before installing the section.
    let layer = layer?
        .as_ref()
        .first_chunk::<2048>()
        .expect("light layer is shorter than 2048 bytes");
    let rows = match (light, sky) {
        (Light::Uniform(v), true) => return changed_uniform_layer(layer, v >> 4),
        (Light::Uniform(v), false) => return changed_uniform_layer(layer, v & 15),
        (Light::Sky(_, v), false) | (Light::Block(_, v), true) => {
            return changed_uniform_layer(layer, *v);
        }
        (Light::Sky(rows, _), true) | (Light::Block(rows, _), false) => rows,
        (Light::Full(full), true) => &full.sky,
        (Light::Full(full), false) => &full.block,
    };
    if layer
        .as_chunks::<8>()
        .0
        .iter()
        .enumerate()
        .all(|(i, row)| u64::from_le_bytes(*row) == rows.row(i))
    {
        None
    } else {
        Some(packet_light_layer(layer))
    }
}

fn changed_uniform_layer(layer: &[u8; 2048], old: u8) -> Option<LightLayer> {
    let next = packet_light_layer(layer);
    (!matches!(next, LightLayer::Uniform(v) if v == old)).then_some(next)
}

fn packet_light_layer(layer: &[u8; 2048]) -> LightLayer {
    let first = layer[0] & 15;
    if layer_is_uniform(layer, first) {
        LightLayer::Uniform(first)
    } else {
        LightLayer::Rows(NibbleRows::from_layer(layer))
    }
}

fn replace_layers(old: Light, sky: Option<LightLayer>, block: Option<LightLayer>) -> Light {
    use LightLayer::{Rows, Uniform};
    let (old_sky, old_block) = match old {
        Light::Uniform(v) => (Uniform(v >> 4), Uniform(v & 15)),
        Light::Sky(rows, v) => (Rows(rows), Uniform(v)),
        Light::Block(rows, v) => (Uniform(v), Rows(rows)),
        Light::Full(full) => (Rows(full.sky), Rows(full.block)),
    };
    match (
        sky.unwrap_or_else(|| old_sky.compact()),
        block.unwrap_or_else(|| old_block.compact()),
    ) {
        (Uniform(s), Uniform(b)) => Light::Uniform(s << 4 | b),
        (Rows(s), Uniform(b)) => Light::Sky(s, b),
        (Uniform(s), Rows(b)) => Light::Block(b, s),
        (Rows(sky), Rows(block)) => Light::Full(Box::new(FullLight { sky, block })),
    }
}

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
struct Region<'w, 's> {
    world: &'w mut dyn LightWorld,
    layout: ColumnLayout,
    slots: &'s mut Vec<Slot>,
    /// Section key (cx, s, cz) to slot, `NONE` where the chunk isn't lit.
    index: &'s mut FxHashMap<Pos, u32>,
    last: (Pos, u32),
}
struct Slot {
    key: Pos,
    /// The world's section; its light is the value before this relight.
    section: Arc<Section>,
    light: Option<Box<[u8; 4096]>>,
    /// Lazy palette emission cache for `lt_sources`: 0 = unknown, 1 = none, 2 = may emit.
    has_emitters: u8,
    /// Lazy palette shape cache for `relight_layer`: 0 = unknown, 1 = none, 2 = may have shaped.
    has_shaped: u8,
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
type Pos = (i32, i32, i32);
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
fn classes_differing_light(old: &Light, new: &[u8; 4096]) -> u32 {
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
fn lowest_sky_source(world: &Region<'_, '_>, tables: &LightTables, x: i32, z: i32) -> i32 {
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
fn reaches_unlit(changed: &LightChanges, unlit: impl Fn(i32, i32) -> bool) -> bool {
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
fn relight_region(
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
fn relight_layer(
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chunk::{HEIGHT, MIN_Y, SECTIONS};

    mod buried_sources;

    #[test]
    fn changed_cells_dirty_only_the_sections_within_a_block() {
        let dirty = |cells: &[(usize, usize, usize)]| {
            let a = [0u8; 4096];
            let mut b = a;
            for &(x, y, z) in cells {
                b[y << 8 | z << 4 | x] = 1;
            }
            let mut changes = LightChanges::default();
            changes.add((0, 5, 0), LightChanges::classes_differing(&a, &b));
            let mut out = Vec::new();
            changes.dirty_sections(|p| out.push(p));
            out.sort_unstable();
            out
        };
        assert_eq!(dirty(&[]), Vec::<Pos>::new());
        assert_eq!(dirty(&[(5, 5, 5), (9, 1, 14)]), vec![(0, 5, 0)]);
        assert_eq!(dirty(&[(0, 5, 5)]), vec![(-1, 5, 0), (0, 5, 0)]);
        assert_eq!(
            dirty(&[(15, 15, 5)]),
            vec![(0, 5, 0), (0, 6, 0), (1, 5, 0), (1, 6, 0)]
        );
        assert_eq!(dirty(&[(0, 0, 0)]).len(), 8);
    }

    pub(crate) const AIR: u32 = 0;
    const STONE: u32 = 1;
    pub(crate) const TORCH: u32 = 2;
    const SLAB: u32 = 3;
    /// Air, stone, torch and a bottom slab (full bottom face, half sides,
    /// empty top), with a third face shape for the half sides.
    pub(crate) fn tables() -> LightTables {
        let cell = |dampening, emission, faces: [u16; 6]| Cell {
            dampening,
            emission,
            dynamic: false,
            shaped: faces.iter().any(|f| *f != EMPTY),
            faces,
        };
        LightTables::from_parts(
            vec![
                cell(0, 0, [EMPTY; 6]),
                cell(15, 0, [FULL; 6]),
                cell(0, 14, [EMPTY; 6]),
                cell(0, 0, [FULL, EMPTY, 2, 2, 2, 2]),
            ],
            // empty, full, half: only pairs with a full face cover the square.
            vec![false, true, false, true, true, true, false, true, false],
            3,
        )
    }
    pub(crate) fn world(edit: impl Fn(&mut Chunk)) -> HashMap<(i32, i32), Arc<Chunk>> {
        world_of(crate::chunk::ColumnLayout::VANILLA, edit)
    }
    /// Lit chunks around (0, 0) of `layout`, stone up to y 0.
    fn world_of(
        layout: crate::chunk::ColumnLayout,
        edit: impl Fn(&mut Chunk),
    ) -> HashMap<(i32, i32), Arc<Chunk>> {
        lit_world(layout, &tables(), edit)
    }
    /// `world_of`, lit with `tables`.
    fn lit_world(
        layout: crate::chunk::ColumnLayout,
        tables: &LightTables,
        edit: impl Fn(&mut Chunk),
    ) -> HashMap<(i32, i32), Arc<Chunk>> {
        let mut chunks = HashMap::new();
        for z in -1..=1 {
            for x in -1..=1 {
                let mut c = Chunk::with_layout(x, z, layout);
                for y in layout.min_y()..0 {
                    for i in 0..256 {
                        c.set(i & 15, y, i >> 4, STONE);
                    }
                }
                if (x, z) == (0, 0) {
                    edit(&mut c);
                }
                chunks.insert((x, z), c);
            }
        }
        chunks
            .keys()
            .map(|&(x, z)| {
                let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                    std::array::from_fn(|dx| chunks.get(&(x + dx as i32 - 1, z + dz as i32 - 1)))
                });
                let mut c = chunks[&(x, z)].clone();
                apply_lighting(&mut c, light_chunk(&region, tables, true));
                c.lit = true;
                ((x, z), Arc::new(c))
            })
            .collect()
    }
    fn sky(world: &HashMap<(i32, i32), Arc<Chunk>>, x: i32, y: i32, z: i32) -> u8 {
        world[&(x >> 4, z >> 4)].light(x & 15, y, z & 15) >> 4
    }
    fn block(world: &HashMap<(i32, i32), Arc<Chunk>>, x: i32, y: i32, z: i32) -> u8 {
        world[&(x >> 4, z >> 4)].light(x & 15, y, z & 15) & 15
    }

    /// A big fill at the edge of a region's chunks (the chunk it sends light to belongs to another region and is
    /// not in its world) gives the light of the whole level, once the chunks are in one world and the chunks
    /// around the fill are lit again from the blocks (`World::seam_light`): the light is the same as where the
    /// fill was relit in a world that held every chunk.
    #[test]
    fn a_fill_at_the_edge_of_a_region_converges_to_the_light_of_a_whole_level() {
        let t = tables();
        let before = world(|_| {});
        // Torches on 8 x 8 blocks at the east edge of chunk (0, 0).
        let fill: Vec<Pos> = (8..16)
            .flat_map(|x| (4..12).map(move |z| (x, 0, z)))
            .collect();
        let apply = |w: &mut HashMap<(i32, i32), Arc<Chunk>>| {
            let chunk = Arc::make_mut(w.get_mut(&(0, 0)).unwrap());
            for &(x, y, z) in &fill {
                chunk.set(x, y, z, TORCH);
            }
        };
        // The level that held every chunk.
        let mut whole = before.clone();
        apply(&mut whole);
        relight(
            &mut whole,
            &t,
            true,
            &fill,
            false,
            &mut LightChanges::default(),
        );
        // The region that held the west chunks only: the light sent east is lost.
        let mut region: HashMap<_, _> = before
            .iter()
            .filter(|((x, _), _)| *x <= 0)
            .map(|(k, c)| (*k, c.clone()))
            .collect();
        apply(&mut region);
        relight(
            &mut region,
            &t,
            true,
            &fill,
            false,
            &mut LightChanges::default(),
        );
        assert_ne!(
            block(&region, 0, 0, 5),
            0,
            "the torches lit their own chunk"
        );
        // The east chunks come in; the chunks around the fill are lit again from the blocks.
        let mut merged = region;
        merged.extend(
            before
                .iter()
                .filter(|((x, _), _)| *x > 0)
                .map(|(k, c)| (*k, c.clone())),
        );
        let around: Vec<(i32, i32)> = (-1..=1)
            .flat_map(|z| (-1..=1).map(move |x| (x, z)))
            .collect();
        let lit: Vec<_> = around
            .iter()
            .map(|&(x, z)| {
                let r: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                    std::array::from_fn(|dx| {
                        merged
                            .get(&(x + dx as i32 - 1, z + dz as i32 - 1))
                            .map(|c| &**c)
                    })
                });
                let mut c = (*merged[&(x, z)]).clone();
                apply_lighting(&mut c, light_chunk(&r, &t, true));
                ((x, z), Arc::new(c))
            })
            .collect();
        merged.extend(lit);
        for &(cx, cz) in &[(0, 0), (1, 0), (0, 1), (1, 1)] {
            for y in -2..=16 {
                for z in 0..16 {
                    for x in 0..16 {
                        assert_eq!(
                            merged[&(cx, cz)].light(x, y, z),
                            whole[&(cx, cz)].light(x, y, z),
                            "chunk {cx},{cz} block {x},{y},{z}"
                        );
                    }
                }
            }
        }
        // The east chunk really got the torches' light.
        assert!(block(&merged, 16, 0, 5) > 0);
    }

    const LAMP: u32 = 4;
    /// `tables()` and a lamp that emits 4 and lets light through, as a content block
    /// declaring `light: 4`, `occludes: false` and `dynamic_light: true`.
    fn lamp_tables() -> LightTables {
        let mut cells = tables().cells;
        cells.push(Cell {
            dampening: 0,
            emission: 4,
            dynamic: true,
            shaped: false,
            faces: [EMPTY; 6],
        });
        let occludes = vec![false, true, false, true, true, true, false, true, false];
        LightTables::from_parts(cells, occludes, 3)
    }
    /// A lamp at (8, 0, 8) lit by its chunk's light job, with a part's answer stored for it.
    fn lamp_world(tables: &LightTables, answer: Option<u8>) -> HashMap<(i32, i32), Arc<Chunk>> {
        lit_world(crate::chunk::ColumnLayout::VANILLA, tables, |c| {
            c.set(8, 0, 8, LAMP);
            if let Some(answer) = answer {
                let cell = c.dynamic_cell(8, 0, 8).unwrap();
                c.dynamic_emission.insert(cell, answer);
            }
        })
    }
    /// Sets a block of the centre chunk and relights it, as an edit is.
    fn edit(w: &mut HashMap<(i32, i32), Arc<Chunk>>, tables: &LightTables, p: Pos, state: u32) {
        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(p.0, p.1, p.2, state);
        let mut changed = LightChanges::default();
        relight(w, tables, true, &[p], false, &mut changed);
    }

    /// A `dynamic_light` cell emits its chunk's stored answer when its chunk is lit, and its
    /// state's own light without one.
    #[test]
    fn a_light_job_seeds_dynamic_cells_from_their_answers() {
        let tables = lamp_tables();
        let w = lamp_world(&tables, Some(12));
        assert_eq!(block(&w, 8, 0, 8), 12);
        assert_eq!(block(&w, 9, 0, 8), 11);
        assert_eq!(block(&w, 11, 0, 8), 9);
        let w = lamp_world(&tables, None);
        assert_eq!(block(&w, 8, 0, 8), 4);
        assert_eq!(block(&w, 11, 0, 8), 1);
    }

    /// The relight of an edit takes a `dynamic_light` cell's stored answer, as the cell is
    /// placed and as its source again once brighter light around it goes, and ends where the
    /// full light of the same blocks does.
    #[test]
    fn relights_seed_dynamic_cells_from_their_answers() {
        let tables = lamp_tables();
        assert!(
            tables.differs(LAMP, LAMP),
            "a dynamic state set again relights"
        );
        assert!(!tables.differs(STONE, STONE));
        let mut w = lit_world(crate::chunk::ColumnLayout::VANILLA, &tables, |_| {});
        // The lamp placed and its part's answer stored, as the game stores it before the relight.
        let centre = Arc::make_mut(w.get_mut(&(0, 0)).unwrap());
        centre.set(8, 0, 8, LAMP);
        let lamp = centre.dynamic_cell(8, 0, 8).unwrap();
        centre.dynamic_emission.insert(lamp, 12);
        let mut changed = LightChanges::default();
        relight(&mut w, &tables, true, &[(8, 0, 8)], false, &mut changed);
        assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (12, 9));
        // A torch (14) above it outshines it; broken, the lamp's cell is cleared and lit again
        // from its answer, not from the state's 4.
        edit(&mut w, &tables, (8, 1, 8), TORCH);
        assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (13, 10));
        edit(&mut w, &tables, (8, 1, 8), AIR);
        assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (12, 9));
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
        });
        for (si, s) in light_chunk(&region, &tables, true).iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    s.get(i),
                    w[&(0, 0)].sections[si].light(i),
                    "section {si} index {i}"
                );
            }
        }
        // Another state in the cell drops the answer, which was the lamp's.
        edit(&mut w, &tables, (8, 0, 8), AIR);
        edit(&mut w, &tables, (8, 0, 8), LAMP);
        assert!(w[&(0, 0)].dynamic_emission.is_empty());
        assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (4, 1));
    }

    /// The cells the game asks: those holding a `dynamic_light` state, with their answer's key
    /// and their world position, in a chunk away from the origin and below y 0.
    #[test]
    fn dynamic_cells_name_the_lamps_of_a_chunk() {
        let tables = lamp_tables();
        let mut chunk = Chunk::empty(1, -1);
        assert!(!tables.holds_dynamic(&chunk));
        chunk.set(3, -60, 7, LAMP);
        chunk.set(4, -60, 7, STONE);
        assert!(tables.holds_dynamic(&chunk));
        assert!(!self::tables().holds_dynamic(&chunk), "no state is dynamic");
        let cell = chunk.dynamic_cell(3, -60, 7).unwrap();
        assert_eq!(cell, 4 << 8 | 7 << 4 | 3, "section 0, its y 4");
        assert_eq!(
            tables.dynamic_cells(&chunk, |_| true),
            [(cell, [19, -60, -9], LAMP)]
        );
        assert!(tables.dynamic_cells(&chunk, |s| s != 0).is_empty());
    }

    #[test]
    fn torch_light_falls_off_by_one_per_block() {
        let w = world(|c| {
            c.set(8, 0, 8, TORCH);
        });
        assert_eq!(block(&w, 8, 0, 8), 14);
        assert_eq!(block(&w, 9, 0, 8), 13);
        assert_eq!(block(&w, 8, 3, 8), 11);
        assert_eq!(block(&w, 8, -1, 8), 0);
    }
    #[test]
    fn bottom_slab_takes_sky_from_above_but_not_through_its_bottom() {
        // A slab roof over a closed stone room at y 0..2.
        let w = world(|c| {
            for x in 4..13 {
                for z in 4..13 {
                    c.set(x, 3, z, SLAB);
                    for y in 0..3 {
                        let wall = x == 4 || x == 12 || z == 4 || z == 12;
                        c.set(x, y, z, if wall { STONE } else { AIR });
                    }
                }
            }
        });
        assert_eq!(
            sky(&w, 8, 3, 8),
            15,
            "slab cell is lit through its open top"
        );
        // Without the shape test the room would be lit (slabs have no dampening).
        assert_eq!(sky(&w, 8, 2, 8), 0, "the full bottom face stops sky light");
    }
    /// #2786: (1, 0) is loaded but its own light job hasn't landed; (0, 0)
    /// was lit from the 3x3's blocks, its torch's light and the far torch's
    /// in (1, 0) both. Taking its torch away darkens everything the torch
    /// lit, the far torch's light at the border too, and `relight` cannot
    /// bring that back from a column it doesn't read. Columns like that are
    /// lit again whole; without it the border stays at 0 for good once
    /// (1, 0)'s light lands beside it.
    #[test]
    fn an_edit_beside_a_column_not_lit_yet_lights_the_column_again() {
        let tables = tables();
        let mut w: HashMap<(i32, i32), Arc<Chunk>> = HashMap::new();
        for z in -1..=1 {
            for x in -1..=1 {
                let mut c = Chunk::empty(x, z);
                for y in MIN_Y..0 {
                    for i in 0..256 {
                        c.set(i & 15, y, i >> 4, STONE);
                    }
                }
                if (x, z) == (0, 0) {
                    c.set(14, 0, 8, TORCH);
                } else if (x, z) == (1, 0) {
                    c.set(6, 0, 8, TORCH);
                }
                w.insert((x, z), Arc::new(c));
            }
        }
        let light = |w: &HashMap<(i32, i32), Arc<Chunk>>, (x, z): (i32, i32)| {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    w.get(&(x + dx as i32 - 1, z + dz as i32 - 1)).map(|c| &**c)
                })
            });
            light_chunk(&region, &tables, true)
        };
        let keys: Vec<_> = w.keys().copied().collect();
        for key in &keys {
            let lights = light(&w, *key);
            let c = Arc::make_mut(w.get_mut(key).unwrap());
            apply_lighting(c, lights);
            c.lit = *key != (1, 0);
        }
        // The far torch at x 22 gives 7 at x 15; (0, 0)'s own torch gives 13.
        assert_eq!(block(&w, 15, 0, 8), 13);

        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(14, 0, 8, AIR);
        let mut changed = LightChanges::default();
        relight(&mut w, &tables, true, &[(14, 0, 8)], false, &mut changed);
        let again = beside_unlit(&changed, |x, z| w.get(&(x, z)).is_some_and(|c| !c.lit));
        for &key in &again {
            let lights = light(&w, key);
            let c = Arc::make_mut(w.get_mut(&key).unwrap());
            apply_relighting(c, lights, &mut LightChanges::default());
        }
        // (1, 0)'s own job lands.
        let lights = light(&w, (1, 0));
        let c = Arc::make_mut(w.get_mut(&(1, 0)).unwrap());
        apply_lighting(c, lights);
        c.lit = true;
        assert_eq!(block(&w, 16, 0, 8), 8);
        assert_eq!(block(&w, 15, 0, 8), 7, "air beside 8 across the border");
        assert_eq!(block(&w, 14, 0, 8), 6);
        assert!(again.contains(&(0, 0)), "{again:?}");
    }
    #[test]
    fn relight_keeps_unchanged_and_unlit_sections() {
        let mut w = world(|_| {});
        Arc::make_mut(w.get_mut(&(1, 0)).unwrap()).lit = false;
        let before = w.clone();
        let same = |w: &HashMap<(i32, i32), Arc<Chunk>>, key| {
            w[&key]
                .sections
                .iter()
                .zip(&before[&key].sections)
                .all(|(a, b)| Arc::ptr_eq(a, b))
        };
        // Cleared and lit back to the same values: nothing is stored.
        relight(
            &mut w,
            &tables(),
            true,
            &[(8, 5, 8)],
            false,
            &mut LightChanges::default(),
        );
        assert!(w.keys().all(|&key| same(&w, key)));
        // Light reaching an unlit chunk isn't written into it.
        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(15, 0, 8, TORCH);
        relight(
            &mut w,
            &tables(),
            true,
            &[(15, 0, 8)],
            false,
            &mut LightChanges::default(),
        );
        assert!(same(&w, (1, 0)));
        assert_eq!(block(&w, 14, 0, 8), 13);
    }
    /// Emitters placed in light at most as bright as theirs (flowing lava
    /// next to lava) only brighten: nothing they lit is darkened and lit
    /// again, and the result is the full relight's.
    #[test]
    fn emitters_placed_in_their_own_light_only_brighten() {
        let mut w = world(|c| {
            c.set(8, 0, 8, TORCH);
        });
        let block = |w: &HashMap<(i32, i32), Arc<Chunk>>, p: Pos| {
            w[&(p.0 >> 4, p.2 >> 4)].light(p.0 & 15, p.1, p.2 & 15) & 15
        };
        for (x, y, z) in [(9, 0, 8), (10, 0, 8), (10, 1, 8), (11, 1, 9), (8, 0, 9)] {
            let around: Vec<Pos> = (-15..=15)
                .flat_map(|dx| {
                    (-3..=3).flat_map(move |dy| (-15..=15).map(move |dz| (x + dx, y + dy, z + dz)))
                })
                .collect();
            let before: Vec<u8> = around.iter().map(|&p| block(&w, p)).collect();
            Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(x, y, z, TORCH);
            let mut changed = LightChanges::default();
            relight(&mut w, &tables(), true, &[(x, y, z)], false, &mut changed);
            for (&p, &was) in around.iter().zip(&before) {
                assert!(block(&w, p) >= was, "{p:?} darkened from {was}");
            }
        }
        // An emitter checked again with its block light unchanged changes
        // nothing, so no section is remeshed.
        let mut changed = LightChanges::default();
        relight(&mut w, &tables(), false, &[(8, 0, 8)], false, &mut changed);
        assert!(changed.is_empty());
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
        });
        for (si, s) in light_chunk(&region, &tables(), true).iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    s.get(i),
                    w[&(0, 0)].sections[si].light(i),
                    "section {si} index {i}"
                );
            }
        }
    }
    #[test]
    fn random_border_relights_match_full_relight() {
        // Edits around every border of chunk (0, 0), at the top and bottom of
        // the world, in batches; a held clone of the chunk must not change.
        let mut w = world(|_| {});
        let held = w[&(0, 0)].clone();
        let tables = tables();
        let mut rng = 0x9e37_79b9_u32;
        let mut next = |n: usize| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as usize % n
        };
        let xz = [-2, -1, 0, 1, 7, 14, 15, 16, 17];
        let ys = [
            MIN_Y,
            MIN_Y + 1,
            -2,
            -1,
            0,
            1,
            15,
            16,
            MIN_Y + HEIGHT - 2,
            MIN_Y + HEIGHT - 1,
        ];
        for _ in 0..60 {
            let positions: Vec<Pos> = (0..1 + next(6))
                .map(|_| (xz[next(xz.len())], ys[next(ys.len())], xz[next(xz.len())]))
                .collect();
            for &(x, y, z) in &positions {
                let state = [TORCH, SLAB, AIR, STONE][next(4)];
                Arc::make_mut(w.get_mut(&(x >> 4, z >> 4)).unwrap()).set(x & 15, y, z & 15, state);
            }
            // Every block of a batch is changed before any is relit, and the positions
            // are relit in two parts, as a client spreads them over frames.
            let (first, rest) = positions.split_at(next(positions.len()));
            for part in [first, rest] {
                relight(
                    &mut w,
                    &tables,
                    true,
                    part,
                    false,
                    &mut LightChanges::default(),
                );
            }
        }
        // Every chunk, the outer ring lit as `world` lit it (no neighbours
        // past the 3x3).
        for (&(cx, cz), chunk) in &w {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    w.get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                        .map(|c| &**c)
                })
            });
            for (si, s) in light_chunk(&region, &tables, true).iter().enumerate() {
                for i in 0..4096 {
                    assert_eq!(
                        s.get(i),
                        chunk.sections[si].light(i),
                        "chunk {cx},{cz} section {si} index {i}"
                    );
                }
            }
        }
        let fresh = world(|_| {});
        for (a, b) in held.sections.iter().zip(&fresh[&(0, 0)].sections) {
            assert!((0..4096).all(|i| a.light(i) == b.light(i)));
        }
    }
    /// An edit whose light stays clear of the unlit column asks for no full light job, and
    /// wherever `beside_unlit` asks for none the incremental relight already equals lighting
    /// every column whole.
    #[test]
    fn an_edit_that_stops_short_of_an_unlit_column_needs_no_full_light() {
        let tables = tables();
        let mut rng = 0x2545_f491_u32;
        let mut next = move |n: usize| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as usize % n
        };
        let full = |w: &HashMap<(i32, i32), Arc<Chunk>>, (x, z): (i32, i32)| {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    w.get(&(x + dx as i32 - 1, z + dz as i32 - 1)).map(|c| &**c)
                })
            });
            light_chunk(&region, &tables, true)
        };
        // Caves with torches under a stone roof with holes, so light crosses every border.
        let layout = crate::chunk::ColumnLayout::VANILLA;
        let mut base = HashMap::new();
        for z in -1..=1 {
            for x in -1..=1 {
                let mut c = Chunk::with_layout(x, z, layout);
                for y in -16..4 {
                    for i in 0..256 {
                        let state = match next(100) {
                            0 => TORCH,
                            1..=4 => SLAB,
                            5..=54 => AIR,
                            _ => STONE,
                        };
                        c.set(
                            i & 15,
                            y,
                            i >> 4,
                            if y == 3 && next(8) > 0 { STONE } else { state },
                        );
                    }
                }
                base.insert((x, z), Arc::new(c));
            }
        }
        let keys: Vec<(i32, i32)> = base.keys().copied().collect();
        let lights: Vec<_> = keys.iter().map(|&key| full(&base, key)).collect();
        for (key, lights) in keys.iter().zip(lights) {
            let c = Arc::make_mut(base.get_mut(key).unwrap());
            apply_lighting(c, lights);
            c.lit = *key != (1, 0);
        }
        // A block in the open, far from the border.
        let mut open = world(|_| {});
        Arc::make_mut(open.get_mut(&(1, 0)).unwrap()).lit = false;
        Arc::make_mut(open.get_mut(&(0, 0)).unwrap()).set(8, 5, 8, STONE);
        let mut changed = LightChanges::default();
        relight(&mut open, &tables, true, &[(8, 5, 8)], false, &mut changed);
        assert!(!changed.is_empty());
        assert!(beside_unlit(&changed, |x, z| (x, z) == (1, 0)).is_empty());
        let mut skipped = 0;
        for trial in 0..300 {
            let mut w = base.clone();
            let positions: Vec<Pos> = (0..1 + next(3))
                .map(|_| {
                    (
                        next(16) as i32 - 2,
                        next(20) as i32 - 16,
                        next(20) as i32 - 2,
                    )
                })
                .filter(|&(x, _, z)| (x >> 4, z >> 4) != (1, 0))
                .collect();
            for &(x, y, z) in &positions {
                let state = [TORCH, SLAB, AIR, STONE][next(4)];
                Arc::make_mut(w.get_mut(&(x >> 4, z >> 4)).unwrap()).set(x & 15, y, z & 15, state);
            }
            let mut changed = LightChanges::default();
            relight(&mut w, &tables, true, &positions, false, &mut changed);
            let unlit = |x, z| (x, z) == (1, 0);
            if !beside_unlit(&changed, unlit).is_empty() {
                continue;
            }
            skipped += 1;
            for &key in keys.iter().filter(|&&key| key != (1, 0)) {
                let lit = full(&w, key);
                for (si, (s, chunk)) in lit.iter().zip(&w[&key].sections).enumerate() {
                    for i in 0..4096 {
                        assert_eq!(
                            chunk.light(i),
                            s.get(i),
                            "trial {trial} {positions:?} chunk {key:?} section {si} index {i}"
                        );
                    }
                }
            }
        }
        assert!(skipped > 30, "only {skipped} edits stayed clear");
    }
    #[test]
    fn a_tall_column_is_lit_to_its_top() {
        let layout = crate::chunk::ColumnLayout::new(-64, 2096).unwrap();
        let mut chunk = Chunk::with_layout(0, 0, layout);
        for i in 0..256 {
            chunk.set(i & 15, 1600, i >> 4, STONE);
        }
        chunk.set(8, 1500, 8, TORCH);
        let region = [[None; 3], [None, Some(&chunk), None], [None; 3]];
        let lights = light_chunk(&region, &tables(), true);
        assert_eq!(lights.len(), 131);
        apply_lighting(&mut chunk, lights);
        assert_eq!(chunk.light(8, 1500, 8) & 15, 14);
        assert_eq!(chunk.light(8, 1501, 8) & 15, 13);
        assert_eq!(chunk.light(8, 1601, 8) >> 4, 15);
        assert_eq!(chunk.light(8, 1599, 8) >> 4, 0, "under the roof");
        assert_eq!(chunk.light(8, 2031, 8), 0xF0);
        // The empty sections above are one shared allocation.
        let top = chunk.sections.len() - 1;
        assert!(Arc::ptr_eq(&chunk.sections[top], &chunk.sections[top - 10]));
        let other = Chunk::with_layout(1, 0, layout);
        apply_lighting(&mut other.clone(), vec![Light::Uniform(0xF0); 131]);
        let mut lit = other.clone();
        apply_lighting(&mut lit, vec![Light::Uniform(0xF0); 131]);
        assert!(Arc::ptr_eq(&chunk.sections[top], &lit.sections[top]));
    }
    #[test]
    #[ignore = "daily"]
    fn a_tall_column_relights_as_its_full_light_and_keys_its_sections() {
        let layout = crate::chunk::ColumnLayout::new(-64, 2096).unwrap();
        let mut w = world_of(layout, |c| {
            for i in 0..256 {
                c.set(i & 15, 1900, i >> 4, STONE);
            }
        });
        let edits = [
            ((8, 1800, 8), TORCH),
            ((8, 1900, 8), AIR),
            ((3, 2020, 3), TORCH),
        ];
        let mut changed = LightChanges::default();
        for ((x, y, z), state) in edits {
            Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(x, y, z, state);
            relight(&mut w, &tables(), true, &[(x, y, z)], false, &mut changed);
        }
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
        });
        let full = light_chunk(&region, &tables(), true);
        assert_eq!(full.len(), 131);
        for (si, s) in full.iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    s.get(i),
                    w[&(0, 0)].sections[si].light(i),
                    "section {si} index {i}"
                );
            }
        }
        // y 2020 is section 130 of the tall column, the top one.
        assert!(
            changed
                .sections()
                .any(|(x, sy, z)| (x, sy, z) == (0, 130, 0))
        );
        let mut dirty = Vec::new();
        changed.dirty_sections(|s| dirty.push(s.1));
        assert!(dirty.iter().all(|&sy| (0..131).contains(&sy)), "{dirty:?}");
    }
    #[test]
    fn incremental_relight_matches_full_relight() {
        let mut w = world(|c| {
            c.set(8, 0, 8, TORCH);
        });
        let edits = [
            ((8, 0, 8), AIR),
            ((9, 1, 8), STONE),
            ((3, 2, 3), TORCH),
            ((8, 5, 8), SLAB),
            ((8, -1, 8), AIR),
        ];
        for ((x, y, z), state) in edits {
            Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(x, y, z, state);
            relight(
                &mut w,
                &tables(),
                true,
                &[(x, y, z)],
                false,
                &mut LightChanges::default(),
            );
        }
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
        });
        let full = light_chunk(&region, &tables(), true);
        for (si, s) in full.iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    s.get(i),
                    w[&(0, 0)].sections[si].light(i),
                    "section {si} index {i}"
                );
            }
        }
    }
    #[test]
    fn lighting_result_preserves_current_edits_and_snapshots() {
        let mut current = Chunk::empty(0, 0);
        current.set(8, MIN_Y, 8, TORCH);
        let region = [[None; 3], [None, Some(&current), None], [None; 3]];
        let lights = light_chunk(&region, &tables(), true);
        let storage = |light: &Light| match light {
            Light::Full(full) => full.sky.storage_ptr(),
            Light::Sky(rows, _) | Light::Block(rows, _) => rows.storage_ptr(),
            Light::Uniform(_) => panic!("torch light varies"),
        };
        let result_storage = storage(&lights[0]);
        let snapshot = current.clone();
        current.set(8, MIN_Y, 8, STONE);
        Arc::make_mut(&mut current.sections[0]).biomes.set(0, 3);
        let edited_snapshot = current.clone();
        apply_lighting(&mut current, lights);
        assert_eq!(
            result_storage,
            storage(&current.sections[0].light),
            "returned light storage moves without cloning"
        );
        current.lit = true;
        assert_eq!(current.get(8, MIN_Y, 8), STONE);
        assert_eq!(current.sections[0].biomes.get(0), 3);
        assert_eq!(snapshot.get(8, MIN_Y, 8), TORCH);
        assert_eq!(edited_snapshot.sections[0].light(index(8, MIN_Y, 8)), 0xF0);
        let mut world = HashMap::from([((0, 0), Arc::new(current))]);
        // Streaming replays edits made after the job snapshot with force=true.
        let mut changed = LightChanges::default();
        relight(
            &mut world,
            &tables(),
            true,
            &[(8, MIN_Y, 8)],
            true,
            &mut changed,
        );
        assert!(!changed.is_empty());
        let region = [[None; 3], [None, Some(&*world[&(0, 0)]), None], [None; 3]];
        let fresh = light_chunk(&region, &tables(), true);
        for (section, light) in world[&(0, 0)].sections.iter().zip(fresh) {
            for i in 0..4096 {
                assert_eq!(section.light(i), light.get(i));
            }
        }
    }

    #[test]
    fn relighting_reports_exactly_the_changed_positions() {
        let mut chunk = Chunk::empty(1, -1);
        chunk.set(3, MIN_Y + 20, 5, TORCH);
        let lit = |c: &Chunk| {
            let region = [[None; 3], [None, Some(c), None], [None; 3]];
            light_chunk(&region, &tables(), true)
        };
        let light = lit(&chunk);
        apply_lighting(&mut chunk, light);
        let sections: Vec<_> = chunk.sections.iter().map(Arc::as_ptr).collect();
        // The same light again: nothing changes and no section is copied.
        let light = lit(&chunk);
        let mut changed = LightChanges::default();
        apply_relighting(&mut chunk, light, &mut changed);
        assert!(changed.is_empty());
        assert_eq!(
            sections,
            chunk.sections.iter().map(Arc::as_ptr).collect::<Vec<_>>()
        );
        let before = chunk.clone();
        chunk.set(3, MIN_Y + 20, 5, STONE);
        let light = lit(&chunk);
        apply_relighting(&mut chunk, light, &mut changed);
        let mut expected = LightChanges::default();
        for (sy, (old, new)) in before.sections.iter().zip(&chunk.sections).enumerate() {
            for i in 0..4096 {
                if old.light(i) != new.light(i) {
                    let (x, y, z) = (i as i32 & 15, (i >> 8) as i32, (i >> 4) as i32 & 15);
                    expected.push((16 + x, MIN_Y + sy as i32 * 16 + y, -16 + z));
                }
            }
        }
        assert!(!expected.is_empty());
        assert_eq!(changed, expected);
        // Only the torch's section and the two it lights into are copied.
        let copied = sections
            .iter()
            .zip(&chunk.sections)
            .filter(|(old, new)| **old != Arc::as_ptr(new))
            .count();
        assert!(copied <= 3, "{copied} sections copied");
    }

    #[test]
    fn changes_dirty_the_sections_within_a_block_of_each_cell() {
        // Cells inside sections, on each face and corner, at the bottom and
        // top of the world, on negative coordinates.
        let mut cells = Vec::new();
        for x in [-17, -16, -1, 0, 7, 15, 16, 31] {
            for y in [
                MIN_Y,
                MIN_Y + 15,
                MIN_Y + 16,
                70,
                79,
                80,
                MIN_Y + HEIGHT - 1,
            ] {
                for z in [-33, -32, 5, 15] {
                    cells.push((x, y, z));
                }
            }
        }
        for n in [1, 2, cells.len()] {
            for start in 0..cells.len().min(8) {
                let some: Vec<Pos> = cells.iter().copied().cycle().skip(start).take(n).collect();
                let mut changes = LightChanges::default();
                some.iter().for_each(|&c| changes.push(c));
                let mut dirty = std::collections::BTreeSet::new();
                changes.dirty_sections(|s| {
                    dirty.insert(s);
                });
                let mut expected = std::collections::BTreeSet::new();
                for &(x, y, z) in &some {
                    for (dx, dy, dz) in (-1..=1)
                        .flat_map(|a| (-1..=1).flat_map(move |b| (-1..=1).map(move |c| (a, b, c))))
                    {
                        let s = (y + dy - MIN_Y) >> 4;
                        if (0..SECTIONS as i32).contains(&s) {
                            expected.insert(((x + dx) >> 4, s, (z + dz) >> 4));
                        }
                    }
                }
                assert_eq!(dirty, expected, "{some:?}");
                let sections: std::collections::BTreeSet<_> = changes.sections().collect();
                let own: std::collections::BTreeSet<_> = some
                    .iter()
                    .map(|&(x, y, z)| (x >> 4, (y - MIN_Y) >> 4, z >> 4))
                    .collect();
                assert_eq!(sections, own);
            }
        }
    }

    #[test]
    fn stored_layers_fill_the_column_as_vanilla_reads_them() {
        // Section 10's sky layer is 7 on its bottom row and 3 above; no
        // layers anywhere else; a block layer of 5 in section 2.
        let mut sky = vec![0x33u8; 2048];
        sky[..128].fill(0x77);
        let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        layers[10].0 = Some(sky);
        layers[2].1 = Some(vec![0x55; 2048]);
        let mut chunk = Chunk::empty(0, 0);
        light_from_layers(&mut chunk, &layers, [15; 256], true);
        let at = |c: &Chunk, si: usize, i: usize| c.sections[si].light(i);
        assert!(chunk.lit && chunk.light_loaded);
        assert!(
            matches!(chunk.sections[11].light, Light::Uniform(0xF0)),
            "above: open sky"
        );
        assert_eq!((at(&chunk, 10, 0), at(&chunk, 10, 4095)), (0x70, 0x30));
        // Below, each section repeats the bottom row of the stored one above.
        assert!(matches!(chunk.sections[9].light, Light::Uniform(0x70)));
        assert_eq!(at(&chunk, 2, 100), 0x75, "block light only where stored");
        assert!(matches!(chunk.sections[0].light, Light::Uniform(0x70)));

        // A light update replaces one kind of light in the sections it names.
        let mut update: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        update[2].1 = Some(vec![0; 2048]);
        update[3].0 = Some(vec![0x77; 2048]);
        let changed = update_light_layers(&mut chunk, &update, true);
        assert_eq!(changed, vec![2]);
        assert!(matches!(chunk.sections[2].light, Light::Uniform(0x70)));
        update[3].0 = Some(vec![0xFF; 2048]);
        assert_eq!(
            update_light_layers(&mut chunk, &update, false),
            Vec::<usize>::new(),
            "no sky storage"
        );
    }

    #[test]
    fn pack_lighting_matches_staging_reference_including_partial_heights() {
        fn ref_pack_lighting(
            sections: usize,
            h: usize,
            light: &[u8],
            sky_light: bool,
        ) -> Vec<Light> {
            let open = if sky_light { 0xF0 } else { 0x00 };
            let mut data = [open; 4096];
            (0..sections)
                .map(|si| {
                    if si * 16 >= h {
                        return Light::Uniform(open);
                    }
                    for ly in 0..16 {
                        let y = si * 16 + ly;
                        if y >= h {
                            let out_row = ly << 8;
                            data[out_row..out_row + 256].fill(open);
                            continue;
                        }
                        let y_offset = y * (W * W);
                        for lz in 0..16 {
                            let p_row = y_offset + (16 + lz) * W + 16;
                            let out_row = (ly << 8) | (lz << 4);
                            data[out_row..out_row + 16].copy_from_slice(&light[p_row..p_row + 16]);
                        }
                    }
                    Light::from_slice(&data)
                })
                .collect()
        }

        let mut rng = 0x517C_C1B7_2722_0A95u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 56) as u8
        };

        for h in [0usize, 1, 7, 15, 16, 23, 32, 39] {
            let sections = 4;
            let mut buf = vec![0xAAu8; h * (W * W)];
            for si in 0..sections {
                for ly in 0..16 {
                    let y = si * 16 + ly;
                    if y >= h {
                        break;
                    }
                    for lz in 0..16 {
                        let row = y * (W * W) + (16 + lz) * W + 16;
                        for lx in 0..16 {
                            buf[row + lx] = match si {
                                0 => 0x00,                   // uniform
                                1 => (next() & 0xF0) | 0x04, // sky-only
                                2 => 0xC0 | (next() & 0x0F), // block-only
                                _ => next(),                 // full random
                            };
                        }
                    }
                }
            }
            for sky_light in [false, true] {
                let got = pack_lighting(sections, h, &buf, sky_light, W, 16 * W + 16);
                let want = ref_pack_lighting(sections, h, &buf, sky_light);
                assert_eq!(got.len(), want.len());
                for (si, (g, w)) in got.iter().zip(&want).enumerate() {
                    assert!(
                        light_exact_eq(g, w),
                        "pack_lighting mismatch h={h} sky_light={sky_light} si={si}"
                    );
                }
            }
        }
    }

    #[test]
    fn layer_import_and_update_match_scalar_reference_all_combinations() {
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut rand_layer = |len: usize| -> Vec<u8> {
            (0..len)
                .map(|_| {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    (rng >> 56) as u8
                })
                .collect()
        };

        // Non-uniform `above` array exercising every nibble 0..15.
        let above_init: [u8; 256] = std::array::from_fn(|i| ((i * 7 + 3) & 15) as u8);

        for sky_light in [false, true] {
            // Cover (None, None), (Some(2048), None), (None, Some(2048)), (Some(2048), Some(2048)),
            // uniform sky, and short/padded non-2048 layers in one column.
            let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
            layers[12] = (Some(rand_layer(2048)), Some(rand_layer(2048)));
            layers[11] = (None, Some(rand_layer(2048)));
            layers[10] = (None, None);
            layers[9] = (Some(rand_layer(2048)), None);
            layers[8] = (Some(vec![0x66; 2048]), Some(rand_layer(2048)));
            layers[7] = (Some(rand_layer(2048)), Some(vec![0x22; 2048]));
            layers[6] = (None, Some(rand_layer(2048)));
            layers[5] = (Some(rand_layer(2048)), Some(rand_layer(2050))); // non-2048 fallback arm

            // Reference scalar computation for `light_from_layers`.
            let mut ref_above = above_init;
            let mut expected_sections = vec![[0u8; 4096]; SECTIONS];
            for si in (0..SECTIONS).rev() {
                let sky = layers[si].0.as_ref().filter(|_| sky_light);
                let block = layers[si].1.as_ref();
                let mut data = [0u8; 4096];
                for (i, packed) in data.iter_mut().enumerate() {
                    let s = sky.map_or(ref_above[i & 255], |a| nibble(a, i));
                    let b = block.map_or(0, |a| nibble(a, i));
                    *packed = (s << 4) | b;
                }
                for (i, a) in ref_above.iter_mut().enumerate() {
                    *a = data[i] >> 4;
                }
                expected_sections[si] = data;
            }

            let mut chunk = Chunk::empty(0, 0);
            light_from_layers(&mut chunk, &layers, above_init, sky_light);
            for (si, want) in expected_sections.iter().enumerate() {
                assert_eq!(
                    *chunk.sections[si].light.to_array(),
                    *want,
                    "light_from_layers mismatch sky_light={sky_light} si={si}"
                );
            }

            // Now test `update_light_layers` starting from all 4 `Light` variants
            // (Uniform, Sky, Block, Full) and every update combination + no-op unchanged updates.
            let sky_u = rand_layer(2048);
            let blk_u = rand_layer(2048);
            let uniform_arr = [0x94u8; 4096];
            let sky_only_arr: [u8; 4096] =
                std::array::from_fn(|i| (((i * 3) & 15) as u8) << 4 | 0x05);
            let blk_only_arr: [u8; 4096] = std::array::from_fn(|i| 0xB0 | (((i * 5) & 15) as u8));
            let full_arr: [u8; 4096] = std::array::from_fn(|i| {
                ((((i * 7) & 15) as u8) << 4) | (((i * 11 + 1) & 15) as u8)
            });

            let seed_lights = [
                Light::Uniform(0x94),
                Light::from_slice(&sky_only_arr),
                Light::from_slice(&blk_only_arr),
                Light::full(&full_arr),
                Light::full(&sky_only_arr),
                Light::full(&blk_only_arr),
            ];
            let seed_arrays = [
                uniform_arr,
                sky_only_arr,
                blk_only_arr,
                full_arr,
                sky_only_arr,
                blk_only_arr,
            ];

            for (v_idx, (seed_light, seed_arr)) in seed_lights.iter().zip(&seed_arrays).enumerate()
            {
                let mut c = Chunk::empty(0, 0);
                for si in 0..10 {
                    Arc::make_mut(&mut c.sections[si]).light = seed_light.clone();
                }
                // Extract exact layers of `seed_light` for unchanged no-op cases.
                let mut same_sky = [0u8; 2048];
                let mut same_blk = [0u8; 2048];
                seed_light.write_layer(true, &mut same_sky);
                seed_light.write_layer(false, &mut same_blk);

                let mut updates: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> =
                    vec![(None, None); SECTIONS];
                updates[0] = (Some(sky_u.clone()), Some(blk_u.clone())); // both changed
                updates[1] = (Some(sky_u.clone()), None); // sky only changed
                updates[2] = (None, Some(blk_u.clone())); // block only changed
                updates[3] = (Some(same_sky.to_vec()), Some(same_blk.to_vec())); // unchanged both
                updates[4] = (Some(same_sky.to_vec()), None); // unchanged sky
                updates[5] = (None, Some(same_blk.to_vec())); // unchanged block
                updates[6] = (Some(rand_layer(2050)), None); // padded sky
                updates[8] = (None, Some([same_blk.as_slice(), &[0xFF]].concat()));
                updates[9] = (Some(vec![0x11; 2048]), Some(vec![0x37; 2048]));

                let mut want_changed = Vec::new();
                let mut want_after = vec![*seed_arr; 10];
                for si in 0..10 {
                    let s_opt = updates[si].0.as_ref().filter(|_| sky_light);
                    let b_opt = updates[si].1.as_ref();
                    if s_opt.is_none() && b_opt.is_none() {
                        continue;
                    }
                    let mut next = [0u8; 4096];
                    for (i, dst) in next.iter_mut().enumerate() {
                        let was = seed_arr[i];
                        let s = s_opt.map_or(was >> 4, |a| nibble(a, i));
                        let b = b_opt.map_or(was & 15, |a| nibble(a, i));
                        *dst = (s << 4) | b;
                    }
                    if next != *seed_arr {
                        want_changed.push(si);
                        want_after[si] = next;
                    }
                }

                let got_changed = update_light_layers(&mut c, &updates, sky_light);
                assert_eq!(
                    got_changed, want_changed,
                    "update_light_layers changed mismatch sky_light={sky_light} variant={v_idx}"
                );
                for si in 0..10 {
                    assert_eq!(
                        *c.sections[si].light.to_array(),
                        want_after[si],
                        "update_light_layers data mismatch sky_light={sky_light} variant={v_idx} si={si}"
                    );
                }
            }
        }
    }

    #[test]
    fn light_from_layers_imports_sky_only_directly() {
        // Varying sky-only layer with distinct low/high nibbles must land directly
        // in `Light::Sky(_, 0)` byte-for-byte and propagate its bottom row below.
        let varying_sky: Vec<u8> = (0..2048)
            .map(|k| ((((k * 5 + 1) & 15) << 4) | ((k * 3) & 15)) as u8)
            .collect();
        // Equal low/high nibbles across every byte collapse to `Light::Uniform`.
        let uniform_sky = vec![0x99u8; 2048];
        // Identical bytes whose low and high nibbles differ must stay `Light::Sky`.
        let alternating_sky = vec![0x37u8; 2048];
        let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        layers[10].0 = Some(varying_sky.clone());
        layers[8].0 = Some(uniform_sky);
        layers[6].0 = Some(alternating_sky.clone());

        let mut chunk = Chunk::empty(0, 0);
        light_from_layers(&mut chunk, &layers, [15; 256], true);

        match &chunk.sections[10].light {
            Light::Sky(rows, 0) => assert_eq!(rows.to_layer().as_slice(), varying_sky.as_slice()),
            _ => panic!("expected direct Light::Sky(_, 0) for varying sky-only layer"),
        }
        for i in 0..4096 {
            let want = nibble(&varying_sky, i) << 4;
            assert_eq!(chunk.sections[10].light(i), want, "section 10 cell {i}");
            let inherited = nibble(&varying_sky, i & 255) << 4;
            assert_eq!(
                chunk.sections[9].light(i),
                inherited,
                "section 9 inherited cell {i}"
            );
        }
        assert!(matches!(chunk.sections[8].light, Light::Uniform(0x90)));
        assert!(matches!(chunk.sections[7].light, Light::Uniform(0x90)));
        match &chunk.sections[6].light {
            Light::Sky(rows, 0) => {
                assert_eq!(rows.to_layer().as_slice(), alternating_sky.as_slice())
            }
            _ => panic!("expected Light::Sky(_, 0) for alternating-nibble sky layer"),
        }
        assert_eq!(chunk.sections[6].light(0), 0x70);
        assert_eq!(chunk.sections[6].light(1), 0x30);
        assert_eq!(chunk.sections[5].light(0), 0x70);
        assert_eq!(chunk.sections[5].light(1), 0x30);

        // When sky light is disabled, sky-only layers are ignored rather than imported.
        let mut no_sky_chunk = Chunk::empty(0, 0);
        light_from_layers(&mut no_sky_chunk, &layers, [0; 256], false);
        assert!(
            no_sky_chunk
                .sections
                .iter()
                .all(|s| matches!(s.light, Light::Uniform(0)))
        );
    }

    #[test]
    fn empty_chunk_missing_neighbours_and_no_sky() {
        let mut chunk = Chunk::empty(0, 0);
        for sky in [false, true] {
            let region = [[None; 3], [None, Some(&chunk), None], [None; 3]];
            let lights = light_chunk(&region, &tables(), sky);
            assert_eq!(lights.len(), SECTIONS);
            assert!(
                lights
                    .iter()
                    .all(|v| matches!(v, Light::Uniform(n) if *n == if sky { 0xF0 } else { 0 }))
            );
            apply_lighting(&mut chunk, lights);
            // Uniform sections are one shared allocation (`share_uniform`).
            let first = &chunk.sections[0];
            assert!(chunk.sections.iter().all(|s| Arc::ptr_eq(s, first)));
        }
    }

    // Original main's worker packaging and streaming application. Kept here
    // so the benchmark compares the real former copy/compaction work.
    fn baseline_pack(
        center: &Chunk,
        h: usize,
        sky: &[u8],
        block: &[u8],
    ) -> Vec<Arc<crate::chunk::Section>> {
        let at = |x: usize, y: usize, z: usize| (y * W + z) * W + x;
        let mut sections = Vec::with_capacity(SECTIONS);
        for (si, section) in center.sections.iter().enumerate() {
            let mut out = (**section).clone();
            if si * 16 >= h {
                out.light = Light::Uniform(0xF0);
            } else {
                let mut data = Box::new([0u8; 4096]);
                for ly in 0..16 {
                    let y = si * 16 + ly;
                    if y >= h {
                        for i in 0..256 {
                            data[ly << 8 | i] = 0xF0;
                        }
                        continue;
                    }
                    for lz in 0..16 {
                        for lx in 0..16 {
                            let p = at(16 + lx, y, 16 + lz);
                            data[index(lx as i32, ly as i32, lz as i32)] = sky[p] << 4 | block[p];
                        }
                    }
                }
                out.light = Light::full(&data);
            }
            out.compact();
            sections.push(Arc::new(out));
        }
        sections
    }
    fn baseline_apply(chunk: &mut Chunk, sections: Vec<Arc<crate::chunk::Section>>) {
        for (target, lit) in chunk.sections.iter_mut().zip(sections) {
            let mut section = (**target).clone();
            section.light = lit.light.clone();
            *target = Arc::new(section);
        }
    }

    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_worker_light_results() {
        use std::{hint::black_box, time::Instant};
        let mut fixture = Chunk::empty(0, 0);
        for (si, s) in fixture.sections.iter_mut().enumerate() {
            let section = Arc::make_mut(s);
            for i in 0..4096 {
                section.set(i, ((i + si) % 16) as u32);
            }
            for i in 0..64 {
                section.biomes.set(i, (i % 4) as u32);
            }
            section.light = Light::full(&[0x87; 4096]);
        }
        let h = HEIGHT as usize;
        let sky: Vec<_> = (0..W * W * h).map(|i| (i % 16) as u8).collect();
        let block: Vec<_> = (0..W * W * h).map(|i| ((i / 16) % 16) as u8).collect();
        let packed: Vec<_> = sky.iter().zip(&block).map(|(s, b)| s << 4 | b).collect();
        let mut old = fixture.clone();
        let mut new = fixture.clone();
        baseline_apply(&mut old, baseline_pack(&fixture, h, &sky, &block));
        apply_lighting(
            &mut new,
            pack_lighting(SECTIONS, h, &packed, true, W, 16 * W + 16),
        );
        for (a, b) in old.sections.iter().zip(&new.sections) {
            for i in 0..4096 {
                assert_eq!(a.light(i), b.light(i));
                assert_eq!(a.get(i), b.get(i));
            }
            for i in 0..64 {
                assert_eq!(a.biomes.get(i), b.biomes.get(i));
            }
        }
        for shared in [false, true] {
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..11 {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let mut current = fixture.clone();
                    let held = shared.then(|| current.clone());
                    // Warm up and detach for the uniquely-owned scenario.
                    apply_lighting(
                        &mut current,
                        pack_lighting(SECTIONS, h, &packed, true, W, 16 * W + 16),
                    );
                    let started = Instant::now();
                    for _ in 0..500 {
                        let retained = shared.then(|| current.clone());
                        if optimized {
                            apply_lighting(
                                black_box(&mut current),
                                pack_lighting(
                                    SECTIONS,
                                    h,
                                    black_box(&packed),
                                    true,
                                    W,
                                    16 * W + 16,
                                ),
                            );
                        } else {
                            baseline_apply(
                                black_box(&mut current),
                                baseline_pack(
                                    black_box(&fixture),
                                    h,
                                    black_box(&sky),
                                    black_box(&block),
                                ),
                            );
                        }
                        black_box(retained);
                        black_box(&current);
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e6 / 500.0);
                    }
                    black_box(held);
                }
            }
            for values in &mut times {
                values.sort_by(f64::total_cmp);
            }
            println!(
                "pack+apply shared={shared}: baseline {:.3} us optimized {:.3} us speedup {:.2}x",
                times[0][5],
                times[1][5],
                times[0][5] / times[1][5]
            );
        }
        let payload: usize = fixture.sections.iter().map(|s| s.heap_bytes()).sum();
        println!(
            "fixture heap payload {payload} bytes; old worker clones it plus 24 section Arcs; old application clones current payload and 98304 returned light bytes. New worker clones zero section payload; new application clones current payload only when shared."
        );
    }
    /// Relight cost for torches placed and removed near chunk borders with
    /// slabs flickering around them (fluids next to lava, in the game).
    /// `cargo test --profile fast -p horizon-client relight_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn relight_bench() {
        let mut w: FxHashMap<_, _> = world(|_| {}).into_iter().collect();
        let t = tables();
        let mut rng = 0x2545_f491_u32;
        let mut next = |n: i32| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng % n as u32) as i32
        };
        let start = std::time::Instant::now();
        let mut changed = LightChanges::default();
        for round in 0..400 {
            let state = [TORCH, SLAB, AIR][round % 3];
            let positions: Vec<Pos> = (0..32)
                .map(|_| (next(32) - 8, next(12), next(32) - 8))
                .collect();
            for &(x, y, z) in &positions {
                Arc::make_mut(w.get_mut(&(x >> 4, z >> 4)).unwrap()).set(x & 15, y, z & 15, state);
            }
            relight(&mut w, &t, true, &positions, false, &mut changed);
        }
        println!(
            "relight_bench (large batch: 400 rounds x 32 blocks): {:?}",
            start.elapsed()
        );
    }

    #[test]
    #[ignore]
    fn relight_single_block_bench() {
        let mut w: FxHashMap<_, _> = world(|_| {}).into_iter().collect();
        let t = tables();
        let mut rng = 0x2545_f491_u32;
        let mut next = |n: i32| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng % n as u32) as i32
        };
        let start = std::time::Instant::now();
        let mut changed = LightChanges::default();
        for round in 0..2000 {
            let state = [TORCH, SLAB, AIR][round % 3];
            let pos = (next(32) - 8, next(12), next(32) - 8);
            Arc::make_mut(w.get_mut(&(pos.0 >> 4, pos.2 >> 4)).unwrap()).set(
                pos.0 & 15,
                pos.1,
                pos.2 & 15,
                state,
            );
            relight(&mut w, &t, true, &[pos], false, &mut changed);
        }
        println!(
            "relight_single_block_bench (single block: 2000 rounds): {:?}",
            start.elapsed()
        );
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_light_chunk() {
        use std::time::Instant;
        let t = tables();
        let layout = ColumnLayout::VANILLA;
        let mut chunks = Vec::new();
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                for y in layout.min_y()..64 {
                    for i in 0..256 {
                        c.set(i & 15, y, i >> 4, STONE);
                    }
                }
                for x in 2..14 {
                    for z in 2..14 {
                        c.set(x, 64, z, SLAB);
                    }
                }
                c.set(8, 65, 8, TORCH);
                c.set(4, 30, 4, TORCH);
                chunks.push(c);
            }
        }
        let region = [
            [Some(&chunks[0]), Some(&chunks[1]), Some(&chunks[2])],
            [Some(&chunks[3]), Some(&chunks[4]), Some(&chunks[5])],
            [Some(&chunks[6]), Some(&chunks[7]), Some(&chunks[8])],
        ];

        for _ in 0..5 {
            let _ = light_chunk(&region, &t, true);
        }

        let start = Instant::now();
        let iters = 200;
        for _ in 0..iters {
            let _ = std::hint::black_box(light_chunk(std::hint::black_box(&region), &t, true));
        }
        let elapsed = start.elapsed();
        println!(
            "benchmark_light_chunk: {:?} total, {:.2} µs/chunk",
            elapsed,
            elapsed.as_micros() as f64 / iters as f64
        );
    }

    #[test]
    fn scratch_queues_shrink_above_capacity_cap() {
        let mut scratch = LightScratch::new();
        scratch.buckets[0].resize(100_000, 0);
        scratch.buckets[13].resize(100_000, 0);
        assert!(scratch.buckets[0].capacity() >= 100_000);
        assert!(scratch.buckets[13].capacity() >= 100_000);
        scratch.clear_queues();
        for bucket in &scratch.buckets {
            assert_eq!(bucket.len(), 0);
            assert!(bucket.capacity() < 100_000);
        }
    }

    /// The baseline flood-fill lighting algorithm before the scratch and wavefront optimizations.
    fn old_light_chunk(
        region: &[[Option<&Chunk>; 3]; 3],
        tables: &LightTables,
        sky_light: bool,
    ) -> Vec<Light> {
        let sections = region[1][1].expect("centre chunk").sections.len();
        let mut top_section = 0;
        for chunk in region.iter().flatten().flatten() {
            for (i, s) in chunk.sections.iter().enumerate().rev() {
                if !s.is_uniform(0) {
                    top_section = top_section.max(i + 1);
                    break;
                }
            }
        }
        let h = ((top_section + 1) * 16).min(sections * 16);
        let at = |x: usize, y: usize, z: usize| (y * W + z) * W + x;
        let mut states = vec![0u16; W * W * h];
        let mut sky = vec![0u8; W * W * h];
        let mut block = vec![0u8; W * W * h];
        let mut queue = VecDeque::new();
        let mut sky_queue = VecDeque::new();
        let mut ids = Box::new([0u32; 4096]);
        for (dz, row) in region.iter().enumerate() {
            for (dx, chunk) in row.iter().enumerate() {
                let Some(chunk) = chunk else { continue };
                for (si, section) in chunk.sections.iter().enumerate().take(top_section) {
                    if section.is_uniform(0) {
                        continue;
                    }
                    section.unpack(&mut ids);
                    for (i, &id) in ids.iter().enumerate() {
                        let (lx, lz, ly) = (i & 15, (i >> 4) & 15, i >> 8);
                        let p = at(dx * 16 + lx, si * 16 + ly, dz * 16 + lz);
                        let info = tables.info[id as usize];
                        states[p] = info as u16;
                        let emission = info >> 16;
                        if emission > 0 {
                            block[p] = emission as u8;
                            queue.push_back(p as u32);
                        }
                    }
                }
            }
        }
        let mut present = vec![false; W * W];
        for z in 0..W {
            for x in 0..W {
                present[z * W + x] = region[z / 16][x / 16].is_some();
            }
        }
        let mut lowest = vec![h as i32; W * W];
        let old_packed_edge_occluded = |top: u16, bottom: u16| -> bool {
            bottom & 0xF != 0 || tables.packed_blocked(top, bottom, Direction::Down as usize)
        };
        for z in 0..W {
            for x in 0..W {
                if !present[z * W + x] || !sky_light {
                    continue;
                }
                let mut y = h as i32 - 1;
                sky[at(x, y as usize, z)] = 15;
                while y > 0
                    && !old_packed_edge_occluded(
                        states[at(x, y as usize, z)],
                        states[at(x, y as usize - 1, z)],
                    )
                {
                    y -= 1;
                    sky[at(x, y as usize, z)] = 15;
                }
                lowest[z * W + x] = y;
            }
        }
        for z in 0..W {
            for x in 0..W {
                if !present[z * W + x] || !sky_light {
                    continue;
                }
                let own = lowest[z * W + x];
                let mut deepest = own;
                for (nx, nz) in [
                    (x.wrapping_sub(1), z),
                    (x + 1, z),
                    (x, z.wrapping_sub(1)),
                    (x, z + 1),
                ] {
                    if nx < W && nz < W && present[nz * W + nx] {
                        deepest = deepest.max(lowest[nz * W + nx]);
                    }
                }
                let from = own.max(0) as usize;
                let to = (deepest as usize).min(h.saturating_sub(1));
                for y in from..=to {
                    if sky[at(x, y, z)] == 15 {
                        sky_queue.push_back(at(x, y, z) as u32);
                    }
                }
            }
        }
        let spread = |light: &mut [u8], queue: &mut VecDeque<u32>| {
            while let Some(p) = queue.pop_front() {
                let p = p as usize;
                let level = light[p];
                if level <= 1 {
                    continue;
                }
                let x = p % W;
                let z = (p / W) % W;
                let y = p / (W * W);
                let from = states[p];
                let col = z * W + x;
                macro_rules! neighbour {
                    ($d:expr, $q:expr, $ncol:expr) => {{
                        if present[$ncol] {
                            let q = $q;
                            let to = states[q];
                            let next = level.saturating_sub((to & 0xF).max(1) as u8);
                            if next > light[q] && !tables.packed_blocked(from, to, $d) {
                                light[q] = next;
                                queue.push_back(q as u32);
                            }
                        }
                    }};
                }
                if y > 0 {
                    neighbour!(0, p - W * W, col);
                }
                if y + 1 < h {
                    neighbour!(1, p + W * W, col);
                }
                if z > 0 {
                    neighbour!(2, p - W, col - W);
                }
                if z + 1 < W {
                    neighbour!(3, p + W, col + W);
                }
                if x > 0 {
                    neighbour!(4, p - 1, col - 1);
                }
                if x + 1 < W {
                    neighbour!(5, p + 1, col + 1);
                }
            }
        };
        spread(&mut sky, &mut sky_queue);
        spread(&mut block, &mut queue);
        let packed: Vec<_> = sky.iter().zip(&block).map(|(s, b)| s << 4 | b).collect();
        pack_lighting(sections, h, &packed, sky_light, W, 16 * W + 16)
    }

    /// One light source at a time, 12 to 16 steps from the centre chunk on every side and across
    /// every corner: a lava block in the open, then a hole in a roof. 14 steps away it still lights
    /// one block of the centre chunk, 15 steps away none, and all light is the old algorithm's.
    #[test]
    fn light_from_other_chunks_stops_where_the_centre_chunk_is_out_of_reach() {
        const SOURCE_Y: i32 = -40;
        const ROOF_Y: i32 = -33;
        let t = rich_tables();
        let layout = ColumnLayout::new(-64, 64).unwrap();
        for sky_light in [false, true] {
            let mut chunks: Vec<Chunk> = (0..9)
                .map(|i| {
                    let mut c = Chunk::with_layout(i % 3 - 1, i / 3 - 1, layout);
                    if sky_light {
                        for i in 0..256 {
                            c.set(i & 15, ROOF_Y, i >> 4, STONE);
                        }
                    }
                    c
                })
                .collect();
            let (y, closed, open) = if sky_light {
                (ROOF_Y, STONE, AIR)
            } else {
                (SOURCE_Y, AIR, LAVA)
            };
            for steps in 12..=16usize {
                let near = steps.div_ceil(2);
                let far = steps / 2;
                for (x, z) in [
                    (16 - steps, 20),
                    (31 + steps, 20),
                    (20, 16 - steps),
                    (20, 31 + steps),
                    (16 - near, 16 - far),
                    (31 + near, 16 - far),
                    (16 - near, 31 + far),
                    (31 + near, 31 + far),
                ] {
                    assert_eq!(usize::from(steps_to_inner(x, z, W)), steps);
                    let chunk = z / 16 * 3 + x / 16;
                    let (lx, lz) = ((x & 15) as i32, (z & 15) as i32);
                    chunks[chunk].set(lx, y, lz, open);
                    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                        std::array::from_fn(|dx| Some(&chunks[dz * 3 + dx]))
                    });
                    let old = old_light_chunk(&region, &t, sky_light);
                    let new = light_chunk(&region, &t, sky_light);
                    assert_eq!(old.len(), new.len());
                    for (si, (g, w)) in new.iter().zip(&old).enumerate() {
                        for i in 0..4096 {
                            assert_eq!(
                                g.get(i),
                                w.get(i),
                                "sky={sky_light} source ({x}, {z}) section {si} cell {i}"
                            );
                        }
                    }
                    let (cx, cz) = (x.clamp(16, 31) - 16, z.clamp(16, 31) - 16);
                    let up = (SOURCE_Y - layout.min_y()) as usize;
                    let nearest = new[up / 16].get((up & 15) << 8 | cz << 4 | cx);
                    let level = if sky_light {
                        nearest >> 4
                    } else {
                        nearest & 15
                    };
                    assert_eq!(
                        usize::from(level),
                        15usize.saturating_sub(steps),
                        "sky={sky_light} source ({x}, {z})"
                    );
                    chunks[chunk].set(lx, y, lz, closed);
                }
            }
        }
    }

    /// 600 states of every dampening, the last 300 of them light sources (a
    /// section's palette must hold emitting values too, which take
    /// `states_of`'s other pass).
    fn info_tables() -> LightTables {
        let cells = (0..600u32)
            .map(|id| Cell {
                dampening: (id % 16) as u8,
                emission: if id >= 300 { 14 } else { 0 },
                dynamic: false,
                shaped: false,
                faces: [EMPTY; 6],
            })
            .collect();
        LightTables::from_parts(cells, vec![false, true, true, true], 2)
    }

    /// `states_of` writes what walking the section's `unpack`ed state ids
    /// writes, for every palette the collector can hold: one value, a list of
    /// up to 256 (four to eight bits wide) and the global palette beyond it,
    /// with and without a light source in the palette. The sources all emit 14, so only those on the
    /// section's faces, whose neighbours it does not know, wait for the flood.
    #[test]
    fn section_states_match_the_unpacked_ids() {
        let tables = info_tables();
        let none = FxHashMap::default();
        let at = At {
            x: 0,
            y: 0,
            z: 0,
            w: W,
            dynamic: &none,
        };
        let mut ids = Box::new([0u32; 4096]);
        // (distinct values, the bits the collector stores them in)
        let cases = [
            (1, 0),
            (3, 4),
            (20, 5),
            (40, 6),
            (80, 7),
            (200, 8),
            (300, 16),
        ];
        for (distinct, bits) in cases {
            for emitting in [false, true] {
                let base = if emitting { 300 } else { 0 };
                let values: Vec<u32> = (0..4096)
                    // A pattern that repeats each value the section holds.
                    .map(|i| base + ((i * 7 + i / 16) % distinct) as u32)
                    .collect();
                let section = Section {
                    blocks: Section::from_blocks(values.as_slice().try_into().unwrap()),
                    ..Default::default()
                };
                assert_eq!(
                    section.blocks.bits(),
                    bits,
                    "{distinct} values should be stored in {bits} bits"
                );
                section.unpack(&mut ids);
                let mut want_buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
                let mut want_low16_or = 0u16;
                for (i, &id) in ids.iter().enumerate() {
                    let info = tables.info[id as usize];
                    want_low16_or |= info as u16;
                    if info > 0xFFFF {
                        let em = ((info >> 16) & 15) as u8;
                        let on_face = [i & 15, (i >> 4) & 15, i >> 8]
                            .into_iter()
                            .any(|v| v == 0 || v == 15);
                        if em > 1 && on_face {
                            want_buckets[(em - 2) as usize].push(pack_pos(
                                at.x + (i & 15),
                                at.y + (i >> 8),
                                at.z + ((i >> 4) & 15),
                            ));
                        }
                    }
                }
                let want_flags = if section.blocks.bits() != 0 && section.blocks.palette().is_none()
                {
                    horizon_simd::light::SECTION_ANY_SHAPED
                } else if want_low16_or == 0 {
                    horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
                } else if (want_low16_or & 0xFFF0) != 0 {
                    horizon_simd::light::SECTION_ANY_SHAPED
                } else {
                    0
                };
                for isa in horizon_simd::Isa::supported_list() {
                    let mut states = vec![0u16; W * W * 16];
                    let mut block = vec![0u8; W * W * 16];
                    let mut buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
                    let flags = states_of(
                        &section,
                        &tables,
                        at,
                        &mut states,
                        &mut block,
                        &mut buckets,
                        &mut SectionScratch::new(),
                        isa,
                    );
                    assert_eq!(
                        flags, want_flags,
                        "{isa:?} {distinct} values, emitting {emitting}: flags mismatch"
                    );
                    for (i, &id) in ids.iter().enumerate() {
                        let info = tables.info[id as usize];
                        let p = at.row(i >> 4) + (i & 15);
                        assert_eq!(
                            states[p], info as u16,
                            "{isa:?} {distinct} values, emitting {emitting}: state at {i}"
                        );
                        if info > 0xFFFF {
                            let em = ((info >> 16) & 15) as u8;
                            assert_eq!(block[p], em, "{isa:?} emission at {i}");
                        }
                    }
                    assert_eq!(
                        buckets, want_buckets,
                        "{isa:?} {distinct} values, emitting {emitting}"
                    );
                }
            }
        }

        // Uniform non-air state with low16 == 0 (id=16 has dampening=0, emission=0, unshaped)
        // must report SECTION_ALL_SKY_TRANSPARENT.
        let uniform_zero_low16 = Section {
            blocks: Section::from_blocks(&[16u32; 4096]),
            ..Default::default()
        };
        assert_eq!(uniform_zero_low16.blocks.bits(), 0);
        for isa in horizon_simd::Isa::supported_list() {
            let mut states = vec![0xBEEFu16; W * W * 16];
            let mut block = vec![0u8; W * W * 16];
            let mut buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
            let flags = states_of(
                &uniform_zero_low16,
                &tables,
                at,
                &mut states,
                &mut block,
                &mut buckets,
                &mut SectionScratch::new(),
                isa,
            );
            assert_eq!(
                flags,
                horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT,
                "{isa:?} uniform non-air low16==0"
            );
            assert!(buckets.iter().all(Vec::is_empty));
        }
    }

    /// Threads lighting at once each take their own scratch from the pool: every result is what the old
    /// flood fill gives, and the pool keeps no more than its cap afterwards.
    #[test]
    fn pooled_scratch_lights_like_the_old_algorithm_across_threads() {
        let t = tables();
        let layout = ColumnLayout::VANILLA;
        let mut chunks = Vec::new();
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                for i in 0..256 {
                    c.set(i & 15, 60, i >> 4, STONE);
                }
                c.set(((cx + 1) * 5) & 15, 61, ((cz + 1) * 3) & 15, TORCH);
                c.set(8, 40, 8, TORCH);
                c.set(2, 70 + cx * 3, 14, SLAB);
                chunks.push(c);
            }
        }
        let region: [[Option<&Chunk>; 3]; 3] =
            std::array::from_fn(|dz| std::array::from_fn(|dx| Some(&chunks[dz * 3 + dx])));
        let want = old_light_chunk(&region, &t, true);
        std::thread::scope(|s| {
            for _ in 0..kept_scratch() + 2 {
                s.spawn(|| {
                    for _ in 0..3 {
                        let got = light_chunk(&region, &t, true);
                        assert_eq!(got.len(), want.len());
                        for (g, w) in got.iter().zip(&want) {
                            assert!((0..4096).all(|i| g.get(i) == w.get(i)));
                        }
                    }
                });
            }
        });
        assert!(scratch_pool().kept.len() <= kept_scratch());
    }

    /// Lighting on several threads at once keeps a scratch for each, and once fewer light at a time
    /// the ones none of them takes are freed.
    #[test]
    fn the_scratch_pool_shrinks_to_what_is_lit_at_once() {
        let mut pool = ScratchPool::new();
        let light_at_once = |pool: &mut ScratchPool, threads: usize, rounds: u32| {
            for _ in 0..rounds {
                let held: Vec<_> = (0..threads)
                    .map(|_| pool.take().unwrap_or_else(LightScratch::new))
                    .collect();
                for scratch in held {
                    pool.give(scratch);
                }
            }
        };
        light_at_once(&mut pool, 4, 40);
        assert_eq!(pool.kept.len(), 4);
        light_at_once(&mut pool, 1, 2 * SCRATCH_TRIM_JOBS);
        assert_eq!(pool.kept.len(), 1);
        light_at_once(&mut pool, 2, 2 * SCRATCH_TRIM_JOBS);
        assert_eq!(pool.kept.len(), 2);
    }

    /// One level's streamer releases the pool while another's job is lighting: the job gives its
    /// scratch back to the emptied pool as the old count of jobs runs out.
    #[test]
    fn a_scratch_comes_back_to_a_released_pool() {
        let mut pool = ScratchPool::new();
        let held: Vec<_> = (0..4).map(|_| LightScratch::new()).collect();
        for scratch in held {
            pool.give(scratch);
        }
        pool.unused = 3;
        pool.until_trim = 1;
        let lighting = pool.take().unwrap();
        assert_eq!(pool.release().kept.len(), 3);
        assert!(pool.give(lighting).is_empty());
        assert_eq!(pool.kept.len(), 1);
    }

    #[test]
    fn light_chunk_matches_old_algorithm() {
        let t = tables();
        let layout = ColumnLayout::VANILLA;

        let mut rng = 0x1234_5678_u64;
        let mut next = |max: usize| -> usize {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((rng >> 32) as usize) % max
        };

        let cases = [
            // (sky_light, missing_pattern)
            // 0 = full 3x3
            // 1 = missing corners
            // 2 = missing edges
            // 3 = random missing neighbours
            // 4 = only centre and single neighbour
            (true, 0),
            (false, 0),
            (true, 1),
            (false, 1),
            (true, 2),
            (false, 2),
            (true, 3),
            (false, 3),
            (true, 4),
            (false, 4),
        ];

        for (round, &(sky_light, pattern)) in cases.iter().enumerate() {
            let mut chunks = Vec::new();
            for cz in -1..=1 {
                for cx in -1..=1 {
                    let mut c = Chunk::with_layout(cx, cz, layout);
                    let base_y = -64 + next(64) as i32;
                    for y in layout.min_y()..base_y {
                        for i in 0..256 {
                            c.set(i & 15, y, i >> 4, STONE);
                        }
                    }
                    let features = 10 + next(20);
                    for _ in 0..features {
                        let fx = next(16) as i32;
                        let fz = next(16) as i32;
                        let fy = base_y + next(32) as i32;
                        let block_type = match next(4) {
                            0 => AIR,
                            1 => STONE,
                            2 => TORCH,
                            _ => SLAB,
                        };
                        c.set(fx, fy, fz, block_type);
                    }
                    let roof_y = base_y + 10 + next(10) as i32;
                    for rx in 4..12 {
                        for rz in 4..12 {
                            if next(3) != 0 {
                                c.set(rx, roof_y, rz, SLAB);
                            }
                        }
                    }
                    c.set(8, roof_y - 1, 8, TORCH);
                    c.set(next(16) as i32, roof_y + 2, next(16) as i32, TORCH);
                    c.set(0, base_y + 1, 0, TORCH);
                    c.set(15, base_y + 1, 15, TORCH);

                    chunks.push(c);
                }
            }

            let mut region: [[Option<&Chunk>; 3]; 3] = [[None; 3]; 3];
            for dz in 0..3 {
                for dx in 0..3 {
                    let is_centre = dz == 1 && dx == 1;
                    let chunk_ref = &chunks[dz * 3 + dx];
                    let include = if is_centre {
                        true
                    } else {
                        match pattern {
                            0 => true,
                            1 => (dz + dx) % 2 == 1,
                            2 => (dz + dx) % 2 == 0,
                            3 => next(10) < 6,
                            4 => dz == 1 && dx == 2,
                            _ => true,
                        }
                    };
                    if include {
                        region[dz][dx] = Some(chunk_ref);
                    }
                }
            }

            let old = old_light_chunk(&region, &t, sky_light);
            let new = light_chunk(&region, &t, sky_light);

            assert_eq!(
                old.len(),
                new.len(),
                "round {round}: section count mismatch"
            );
            for si in 0..old.len() {
                for i in 0..4096 {
                    assert_eq!(
                        new[si].get(i),
                        old[si].get(i),
                        "mismatch at round {round} (sky_light={sky_light}, pattern={pattern}), section {si}, index {i} (lx={}, ly={}, lz={}): new={:#04x}, old={:#04x}",
                        i & 15,
                        i >> 8,
                        (i >> 4) & 15,
                        new[si].get(i),
                        old[si].get(i)
                    );
                }
            }
        }
    }

    const TEST_OFFSETS: [(i32, i32, i32); 6] = [
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
        (-1, 0, 0),
        (1, 0, 0),
    ];

    const TOP_SLAB: u32 = 4;
    const WATER: u32 = 5;
    const TINTED_GLASS: u32 = 6;
    const GLOW_LICHEN: u32 = 7;
    const LAVA: u32 = 8;
    const DIM_EMITTER: u32 = 9;
    const DAMP_EMITTER: u32 = 10;
    const DYN_LAMP: u32 = 11;
    const CAVE_AIR: u32 = 12;

    /// Rich test tables covering unshaped/shaped occluders, complementary half-faces,
    /// partial dampening, tinted glass, mixed-level emitters (1, 5, 7, 14, 15), dynamic
    /// emission, and distinct states with identical packed light properties.
    fn rich_tables() -> LightTables {
        const HALF_BOT: u16 = 2;
        const HALF_TOP: u16 = 3;
        let cell = |dampening, emission, dynamic, faces: [u16; 6]| Cell {
            dampening,
            emission,
            dynamic,
            shaped: faces.iter().any(|&f| f != EMPTY),
            faces,
        };
        let n = 4usize;
        let mut occludes = vec![false; n * n];
        for a in 0..n {
            for b in 0..n {
                occludes[a * n + b] = a == FULL as usize
                    || b == FULL as usize
                    || (a == HALF_BOT as usize && b == HALF_TOP as usize)
                    || (a == HALF_TOP as usize && b == HALF_BOT as usize);
            }
        }
        LightTables::from_parts(
            vec![
                cell(0, 0, false, [EMPTY; 6]),
                cell(15, 0, false, [FULL; 6]),
                cell(0, 14, false, [EMPTY; 6]),
                cell(
                    0,
                    0,
                    false,
                    [FULL, EMPTY, HALF_BOT, HALF_BOT, HALF_BOT, HALF_BOT],
                ),
                cell(
                    0,
                    0,
                    false,
                    [EMPTY, FULL, HALF_TOP, HALF_TOP, HALF_TOP, HALF_TOP],
                ),
                cell(1, 0, false, [EMPTY; 6]),
                cell(15, 0, false, [EMPTY; 6]),
                cell(0, 7, false, [EMPTY; 6]),
                cell(0, 15, false, [EMPTY; 6]),
                cell(0, 1, false, [EMPTY; 6]),
                cell(3, 5, false, [EMPTY; 6]),
                cell(0, 4, true, [EMPTY; 6]),
                cell(0, 0, false, [EMPTY; 6]),
            ],
            occludes,
            n,
        )
    }

    #[test]
    fn packed_tables_match_reference_occlusion_for_all_pairs() {
        let t = rich_tables();
        for a in 0..t.info.len() {
            let pa = t.packed_of(a);
            for b in 0..t.info.len() {
                let pb = t.packed_of(b);
                assert_eq!(
                    t.packed_edge_occluded(pa, pb),
                    t.edge_occluded(a, b),
                    "edge_occluded mismatch for ({a}, {b})"
                );
                for d in 0..6 {
                    let fast_blocked = (pa | pb) >= 16 && t.packed_blocked(pa, pb, d);
                    assert_eq!(
                        fast_blocked,
                        t.blocked(a, b, d),
                        "blocked mismatch for ({a}, {b}, dir={d})"
                    );
                }
            }
        }
    }

    /// Reference textbook FIFO `VecDeque` incremental relighter using `tables.blocked`
    /// and `tables.edge_occluded`, used for bit-exact differential verification.
    fn reference_relight(
        world: &mut HashMap<(i32, i32), Arc<Chunk>>,
        tables: &LightTables,
        sky_light: bool,
        positions: &[Pos],
        force: bool,
    ) {
        if positions.is_empty() {
            return;
        }
        let layout = world.layout();
        let (min_y, max_y) = (layout.min_y(), layout.max_y());
        let mut edited: FxHashMap<Pos, Box<[u8; 4096]>> = FxHashMap::default();

        let state_of = |w: &HashMap<(i32, i32), Arc<Chunk>>, p: Pos| -> Option<u32> {
            let s = layout.section_index(p.1)?;
            Some(w.section(p.0 >> 4, s, p.2 >> 4)?.get(index(p.0, p.1, p.2)))
        };
        let level_of = |w: &HashMap<(i32, i32), Arc<Chunk>>,
                        edited: &FxHashMap<Pos, Box<[u8; 4096]>>,
                        sky: bool,
                        p: Pos|
         -> Option<u8> {
            let s = layout.section_index(p.1)?;
            let key = (p.0 >> 4, s as i32, p.2 >> 4);
            let i = index(p.0, p.1, p.2);
            let packed = if let Some(buf) = edited.get(&key) {
                buf[i]
            } else {
                w.section(key.0, s, key.2)?.light(i)
            };
            Some(if sky { packed >> 4 } else { packed & 15 })
        };
        let set_level_of = |w: &HashMap<(i32, i32), Arc<Chunk>>,
                            edited: &mut FxHashMap<Pos, Box<[u8; 4096]>>,
                            sky: bool,
                            p: Pos,
                            val: u8| {
            let Some(s) = layout.section_index(p.1) else {
                return;
            };
            let key = (p.0 >> 4, s as i32, p.2 >> 4);
            let Some(sec) = w.section(key.0, s, key.2) else {
                return;
            };
            let buf = edited.entry(key).or_insert_with(|| sec.light.to_array());
            let i = index(p.0, p.1, p.2);
            let old = buf[i];
            buf[i] = if sky {
                (old & 0x0F) | (val << 4)
            } else {
                (old & 0xF0) | val
            };
        };
        let emission_of = |w: &HashMap<(i32, i32), Arc<Chunk>>, p: Pos| -> u8 {
            let Some(st) = state_of(w, p) else {
                return 0;
            };
            let cell = &tables.cells[st as usize];
            if !cell.dynamic {
                return cell.emission;
            }
            w.dynamic_emission(p.0, p.1, p.2)
                .unwrap_or(cell.emission)
                .min(15)
        };
        let lowest_sky = |w: &HashMap<(i32, i32), Arc<Chunk>>, x: i32, z: i32| -> i32 {
            let mut y = max_y - 1;
            let Some(mut top) = state_of(w, (x, y, z)) else {
                return min_y;
            };
            while y > min_y {
                let Some(bottom) = state_of(w, (x, y - 1, z)) else {
                    break;
                };
                if tables.edge_occluded(top as usize, bottom as usize) {
                    return y;
                }
                top = bottom;
                y -= 1;
            }
            min_y
        };
        let run_layer = |w: &HashMap<(i32, i32), Arc<Chunk>>,
                         edited: &mut FxHashMap<Pos, Box<[u8; 4096]>>,
                         sky: bool,
                         seeds: &[Pos]| {
            let mut dec = VecDeque::new();
            let mut cleared = Vec::new();
            let mut inc = VecDeque::new();
            let mut sources: FxHashMap<(i32, i32), i32> = FxHashMap::default();
            for &p in seeds {
                let Some(old) = level_of(w, edited, sky, p) else {
                    continue;
                };
                if !sky && !force && old > 0 {
                    let em = emission_of(w, p);
                    if em >= old {
                        if em > old {
                            set_level_of(w, edited, false, p, em);
                        }
                        dec.push_back((p, 0));
                        inc.push_back(p);
                        continue;
                    }
                }
                if old > 0 {
                    set_level_of(w, edited, sky, p, 0);
                }
                cleared.push(p);
                dec.push_back((p, if force { 15 } else { old }));
            }
            while let Some((p, from)) = dec.pop_front() {
                for (ox, oy, oz) in TEST_OFFSETS {
                    let q = (p.0 + ox, p.1 + oy, p.2 + oz);
                    let Some(l) = level_of(w, edited, sky, q) else {
                        continue;
                    };
                    if l == 0 {
                        continue;
                    }
                    if l < from || (sky && oy == -1 && l == 15 && from == 15) {
                        set_level_of(w, edited, sky, q, 0);
                        cleared.push(q);
                        dec.push_back((q, l));
                    } else {
                        inc.push_back(q);
                    }
                }
            }
            for &p in &cleared {
                let seed = if sky {
                    let lowest = *sources
                        .entry((p.0, p.2))
                        .or_insert_with(|| lowest_sky(w, p.0, p.2));
                    if p.1 >= lowest { 15 } else { 0 }
                } else {
                    emission_of(w, p)
                };
                if seed > level_of(w, edited, sky, p).unwrap_or(15) {
                    set_level_of(w, edited, sky, p, seed);
                    inc.push_back(p);
                }
            }
            while let Some(p) = inc.pop_front() {
                let Some(from) = state_of(w, p) else {
                    continue;
                };
                let Some(l) = level_of(w, edited, sky, p) else {
                    continue;
                };
                if l <= 1 {
                    continue;
                }
                for (d, (ox, oy, oz)) in TEST_OFFSETS.iter().enumerate() {
                    let q = (p.0 + ox, p.1 + oy, p.2 + oz);
                    let Some(to) = state_of(w, q) else {
                        continue;
                    };
                    let Some(ql) = level_of(w, edited, sky, q) else {
                        continue;
                    };
                    let next = l.saturating_sub(tables.cells[to as usize].dampening.max(1));
                    if next > ql && !tables.blocked(from as usize, to as usize, d) {
                        set_level_of(w, edited, sky, q, next);
                        inc.push_back(q);
                    }
                }
            }
        };

        run_layer(world, &mut edited, false, positions);
        if sky_light {
            let mut seeds = positions.to_vec();
            let mut seen: FxHashMap<(i32, i32), i32> = FxHashMap::default();
            for &(x, _, z) in positions {
                if seen.contains_key(&(x, z)) {
                    continue;
                }
                let src = lowest_sky(world, x, z);
                seen.insert((x, z), src);
                for y in src..max_y {
                    if level_of(world, &edited, true, (x, y, z)).is_some_and(|l| l != 15) {
                        seeds.push((x, y, z));
                    }
                }
                let mut y = src - 1;
                while y >= min_y && level_of(world, &edited, true, (x, y, z)) == Some(15) {
                    seeds.push((x, y, z));
                    y -= 1;
                }
            }
            run_layer(world, &mut edited, true, &seeds);
        }
        for ((cx, s, cz), buf) in edited {
            let s = s as usize;
            let unchanged = world
                .section(cx, s, cz)
                .is_some_and(|sec| (0..4096).all(|i| sec.light(i) == buf[i]));
            if !unchanged {
                world.set_section_light(cx, s, cz, Light::packed(buf));
            }
        }
    }

    /// Differential test of `light_chunk` vs `old_light_chunk` across rich block types:
    /// empty 3x3 (`max_lowest == 0`), asymmetric chunk tops (`chunk_top` bulk sky fill),
    /// top-of-section upward-occluding slabs/stone/water/tinted glass, top-of-world blocks,
    /// flat water surfaces (downward sky propagation), mixed-level emitters (1..=15), and
    /// missing neighbour patterns.
    #[test]
    fn light_chunk_rich_differential_matches_reference() {
        let t = rich_tables();
        let layout = ColumnLayout::new(-64, 64).unwrap();
        let static_states = [
            AIR,
            STONE,
            TORCH,
            SLAB,
            TOP_SLAB,
            WATER,
            TINTED_GLASS,
            GLOW_LICHEN,
            LAVA,
            DIM_EMITTER,
            DAMP_EMITTER,
            CAVE_AIR,
        ];
        let mut rng = 0xCAFE_BABE_1234_5678_u64;
        let mut next = |max: usize| -> usize {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((rng >> 32) as usize) % max
        };

        for round in 0..24usize {
            // The flat-water fixture is round % 6 == 1 (always odd), so alternate its sky
            // mode across cycles or its downward sky seed is never exercised.
            let sky_light = if round % 6 == 1 {
                (round / 6).is_multiple_of(2)
            } else {
                round.is_multiple_of(2)
            };
            let mut chunks = Vec::with_capacity(9);
            for cz in -1..=1 {
                for cx in -1..=1 {
                    let mut c = Chunk::with_layout(cx, cz, layout);
                    match round % 6 {
                        0 => {
                            // Completely empty 3x3 (`max_lowest == 0`).
                        }
                        1 => {
                            // Flat water sheet over air cavity (exercises `own == deepest && own > 0 && damp < 15`).
                            for i in 0..256 {
                                c.set(i & 15, -32, i >> 4, WATER);
                            }
                            if (cx, cz) == (0, 0) {
                                c.set(8, -40, 8, DIM_EMITTER);
                                c.set(9, -40, 8, GLOW_LICHEN);
                                c.set(10, -40, 8, LAVA);
                                c.set(11, -40, 8, DAMP_EMITTER);
                            }
                        }
                        2 => {
                            // Asymmetric heights: one tall chunk up to world top (`max_y - 1`),
                            // others low or empty with top-of-section slabs at `ly == 15`.
                            if (cx, cz) == (1, 1) {
                                for i in 0..256 {
                                    let st = if (i & 3) == 0 { TOP_SLAB } else { STONE };
                                    c.set(i & 15, layout.max_y() - 1, i >> 4, st);
                                    c.set(i & 15, layout.max_y() - 2, i >> 4, WATER);
                                }
                            } else if (cx, cz) == (0, 0) {
                                // `y = -49` is `ly == 15` of section 0 (boundary at `chunk_top * 16`).
                                for x in 0..16 {
                                    for z in 0..16 {
                                        let st = match (x + z) % 5 {
                                            0 => TOP_SLAB,
                                            1 => SLAB,
                                            2 => TINTED_GLASS,
                                            3 => WATER,
                                            _ => AIR,
                                        };
                                        c.set(x, -49, z, st);
                                    }
                                }
                                c.set(7, -50, 7, TORCH);
                                c.set(8, -50, 7, GLOW_LICHEN);
                            }
                        }
                        _ => {
                            // General randomized terrain, complementary slabs, and mixed emitters.
                            let fill_y = layout.min_y() + (next(3) * 16) as i32;
                            for y in layout.min_y()..fill_y {
                                let st = if next(4) == 0 { CAVE_AIR } else { STONE };
                                for i in 0..256 {
                                    c.set(i & 15, y, i >> 4, st);
                                }
                            }
                            for _ in 0..60 {
                                let x = next(16) as i32;
                                let z = next(16) as i32;
                                let y = layout.min_y() + next(layout.height() as usize) as i32;
                                let st = static_states[next(static_states.len())];
                                c.set(x, y, z, st);
                            }
                        }
                    }
                    chunks.push(c);
                }
            }
            let mut region: [[Option<&Chunk>; 3]; 3] = [[None; 3]; 3];
            for (dz, row) in region.iter_mut().enumerate() {
                for (dx, slot) in row.iter_mut().enumerate() {
                    let include = (dz == 1 && dx == 1)
                        || match round % 4 {
                            0 => true,
                            1 => !(dz + dx).is_multiple_of(2),
                            2 => next(10) < 7,
                            _ => dz == 1 || dx == 1,
                        };
                    if include {
                        *slot = Some(&chunks[dz * 3 + dx]);
                    }
                }
            }
            let old = old_light_chunk(&region, &t, sky_light);
            let new = light_chunk(&region, &t, sky_light);
            assert_eq!(
                old.len(),
                new.len(),
                "round {round}: section count mismatch"
            );
            for (si, (g, w)) in new.iter().zip(&old).enumerate() {
                for i in 0..4096 {
                    assert_eq!(
                        g.get(i),
                        w.get(i),
                        "round {round} (sky={sky_light}) section {si} cell {i}: got {:#04x}, want {:#04x}",
                        g.get(i),
                        w.get(i)
                    );
                }
            }
        }
    }

    /// Differential test of `relight` vs textbook FIFO `reference_relight`, exact cell-diff
    /// `LightChanges`, and full `light_chunk` across both compact and full-height Overworld
    /// columns, sky/block layers, `force=true/false`, complementary slabs, water, tinted
    /// glass, mixed emitters, dynamic lights, chunk/section borders, and no-op edits.
    #[test]
    fn relight_differential_matches_reference_bfs_and_exact_changes() {
        let t = rich_tables();
        let all_states = [
            AIR,
            STONE,
            TORCH,
            SLAB,
            TOP_SLAB,
            WATER,
            TINTED_GLASS,
            GLOW_LICHEN,
            LAVA,
            DIM_EMITTER,
            DAMP_EMITTER,
            DYN_LAMP,
            CAVE_AIR,
        ];
        let mut rng = 0x517C_C1B7_2722_0A95_u64;
        let mut next = |max: usize| -> usize {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((rng >> 32) as usize) % max
        };

        for (layout, sky_light, rounds) in [
            (ColumnLayout::new(-32, 64).unwrap(), true, 40usize),
            (ColumnLayout::new(-32, 64).unwrap(), false, 25usize),
            (ColumnLayout::VANILLA, true, 16usize),
        ] {
            let mut w_new = lit_world(layout, &t, |c| {
                // Seed complementary slabs over open sky, water, mixed emitters, and a dynamic lamp.
                for x in 4..12 {
                    for z in 4..12 {
                        c.set(x, 8, z, if (x + z) & 1 == 0 { SLAB } else { TOP_SLAB });
                    }
                }
                c.set(8, 4, 8, WATER);
                c.set(9, 4, 8, GLOW_LICHEN);
                c.set(10, 4, 8, DYN_LAMP);
                if let Some(cell) = c.dynamic_cell(10, 4, 8) {
                    c.dynamic_emission.insert(cell, 11);
                }
            });
            // Re-light initial world with the exact `sky_light` mode for this pass.
            w_new = w_new
                .keys()
                .map(|&(cx, cz)| {
                    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                        std::array::from_fn(|dx| {
                            w_new
                                .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                                .map(|c| &**c)
                        })
                    });
                    let mut c = (*w_new[&(cx, cz)]).clone();
                    apply_lighting(&mut c, light_chunk(&region, &t, sky_light));
                    c.lit = true;
                    ((cx, cz), Arc::new(c))
                })
                .collect();
            let mut w_ref = w_new.clone();

            let xz_coords = [-16, -15, -1, 0, 1, 7, 14, 15, 16, 17, 31];
            let y_coords = [
                layout.min_y(),
                layout.min_y() + 1,
                -1,
                0,
                1,
                4,
                8,
                15,
                16,
                layout.max_y() - 2,
                layout.max_y() - 1,
            ];

            for round in 0..rounds {
                let force = round.is_multiple_of(5);
                let count = if round.is_multiple_of(3) {
                    1
                } else {
                    1 + next(6)
                };
                let mut positions = Vec::with_capacity(count + 1);
                for _ in 0..count {
                    let x = xz_coords[next(xz_coords.len())];
                    let z = xz_coords[next(xz_coords.len())];
                    let y = y_coords[next(y_coords.len())];
                    // Every 4th round also exercise no-op edits where light does not change.
                    if round % 4 != 3 {
                        let st = all_states[next(all_states.len())];
                        let dyn_ans = if st == DYN_LAMP {
                            [None, Some(0), Some(1), Some(9), Some(13), Some(15)][next(6)]
                        } else {
                            None
                        };
                        for world in [&mut w_new, &mut w_ref] {
                            let c = Arc::make_mut(world.get_mut(&(x >> 4, z >> 4)).unwrap());
                            c.set(x & 15, y, z & 15, st);
                            if let Some(cell) = c.dynamic_cell(x & 15, y, z & 15) {
                                if let Some(v) = dyn_ans {
                                    c.dynamic_emission.insert(cell, v);
                                } else {
                                    c.dynamic_emission.remove(&cell);
                                }
                            }
                        }
                    }
                    positions.push((x, y, z));
                }
                if round.is_multiple_of(6)
                    && let Some(&dup) = positions.first()
                {
                    positions.push(dup);
                }

                let before = w_new.clone();
                let mut changed = LightChanges::default();
                relight(&mut w_new, &t, sky_light, &positions, force, &mut changed);
                reference_relight(&mut w_ref, &t, sky_light, &positions, force);

                // 1. Bit-exact match against textbook FIFO reference across all 9 chunks.
                for (&key, new_chunk) in &w_new {
                    let ref_chunk = &w_ref[&key];
                    for (si, (ns, rs)) in new_chunk
                        .sections
                        .iter()
                        .zip(&ref_chunk.sections)
                        .enumerate()
                    {
                        for i in 0..4096 {
                            assert_eq!(
                                ns.light(i),
                                rs.light(i),
                                "sky={sky_light} round={round} force={force} chunk={key:?} sec={si} cell={i}: new={:#04x}, ref={:#04x}",
                                ns.light(i),
                                rs.light(i)
                            );
                        }
                    }
                }

                // 2. Exact match between `changed` and actual stored light diff.
                let mut expected_changed = LightChanges::default();
                expected_changed.keyed(layout);
                for (&(cx, cz), new_chunk) in &w_new {
                    let old_chunk = &before[&(cx, cz)];
                    for (si, (old_s, new_s)) in old_chunk
                        .sections
                        .iter()
                        .zip(&new_chunk.sections)
                        .enumerate()
                    {
                        for i in 0..4096 {
                            if old_s.light(i) != new_s.light(i) {
                                let lx = (i & 15) as i32;
                                let ly = (i >> 8) as i32;
                                let lz = ((i >> 4) & 15) as i32;
                                expected_changed.push((
                                    cx * 16 + lx,
                                    layout.section_y(si) + ly,
                                    cz * 16 + lz,
                                ));
                            }
                        }
                    }
                }
                assert_eq!(
                    changed, expected_changed,
                    "LightChanges mismatch at sky={sky_light} round={round}"
                );
            }

            // 3. Centre chunk matches a fresh full `light_chunk` after all incremental edits.
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| w_new.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
            });
            let full = light_chunk(&region, &t, sky_light);
            for (si, s) in full.iter().enumerate() {
                for i in 0..4096 {
                    assert_eq!(
                        w_new[&(0, 0)].sections[si].light(i),
                        s.get(i),
                        "full light mismatch sky={sky_light} sec={si} cell={i}"
                    );
                }
            }
        }
    }

    #[test]
    fn net_zero_relight_still_reports_its_column_beside_unlit() {
        let mut w = world(|c| {
            c.set(8, 0, 8, TORCH);
        });
        // Relighting a lit air cell with no block change: it goes dark and comes back to
        // the same level, so no stored light changes.
        assert!(block(&w, 15, 0, 8) > 0);
        let mut changed = LightChanges::default();
        relight(&mut w, &tables(), false, &[(15, 0, 8)], false, &mut changed);
        assert!(changed.is_empty());
        assert!(beside_unlit(&changed, |x, z| (x, z) == (1, 0)).contains(&(0, 0)));
    }

    #[test]
    fn light_from_layers_avoids_cow_clones_on_matching_sections() {
        let mut chunk = Chunk::empty(0, 0);
        let initial_ptrs: Vec<_> = chunk.sections.iter().map(Arc::as_ptr).collect();

        let varying_sky: Vec<u8> = (0..2048)
            .map(|k| ((((k * 7 + 3) & 15) << 4) | ((k * 5 + 1) & 15)) as u8)
            .collect();
        let varying_block: Vec<u8> = (0..2048)
            .map(|k| ((((k * 3 + 2) & 15) << 4) | ((k * 11) & 15)) as u8)
            .collect();
        let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        // Sections 10..SECTIONS have (None, None) with uniform above=15 -> already Uniform(0xF0).
        // Section 9 has an explicit uniform sky=15 layer -> already Uniform(0xF0).
        layers[9].0 = Some(vec![0xFF; 2048]);
        // Section 8 has varying sky-only light -> Light::Sky(_, 0).
        layers[8].0 = Some(varying_sky);
        // Section 4 has both sky and block light -> Light::Full.
        layers[4] = (Some(vec![0x73; 2048]), Some(varying_block));
        // Section 2 has uniform sky=0 and varying block light -> Light::Block.
        layers[2] = (
            Some(vec![0x00; 2048]),
            Some((0..2048).map(|k| (k & 0xFF) as u8).collect()),
        );

        light_from_layers(&mut chunk, &layers, [15; 256], true);

        // Upper uniform air sections (9..SECTIONS) must not have been COW-cloned.
        for (si, (sec, &initial)) in chunk.sections.iter().zip(&initial_ptrs).enumerate().skip(9) {
            assert_eq!(
                Arc::as_ptr(sec),
                initial,
                "section {si} was needlessly cloned on matching Uniform(0xF0)"
            );
        }

        // Re-applying the exact same layers must perform zero COW clones across ALL 24 sections.
        // (the sections held shared, so a write through `Arc::make_mut` would copy them
        // instead of updating them in place)
        let held: Vec<Arc<Section>> = chunk.sections.clone();
        let after_first: Vec<_> = held.iter().map(Arc::as_ptr).collect();
        light_from_layers(&mut chunk, &layers, [15; 256], true);
        let after_second: Vec<_> = chunk.sections.iter().map(Arc::as_ptr).collect();
        assert_eq!(
            after_first, after_second,
            "re-applying identical layers must clone zero sections"
        );
        drop(held);

        // A section with matching light but non-minimal uniform blocks must still be compacted.
        chunk.set(0, MIN_Y + 12 * 16, 0, STONE);
        chunk.set(0, MIN_Y + 12 * 16, 0, AIR);
        assert_ne!(chunk.sections[12].blocks.bits(), 0);
        assert!(matches!(chunk.sections[12].light, Light::Uniform(0xF0)));
        light_from_layers(&mut chunk, &layers, [15; 256], true);
        assert_eq!(
            chunk.sections[12].blocks.bits(),
            0,
            "matching-light section with non-minimal uniform blocks must still compact"
        );

        // The uniform-light guard itself, not just `share_uniform` restoring the interned
        // pointer afterwards: a shared section with matching uniform light but varying
        // (non-internable) blocks keeps its pointer, so dropping the guard would clone it.
        let mut varying = Chunk::empty(0, 0);
        for x in 0..16 {
            varying.set(x, MIN_Y + 12 * 16, 0, if x % 2 == 0 { STONE } else { AIR });
        }
        assert!(matches!(varying.sections[12].light, Light::Uniform(0xF0)));
        let held_varying = Arc::clone(&varying.sections[12]);
        let varying_ptr = Arc::as_ptr(&held_varying);
        let empty_layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        light_from_layers(&mut varying, &empty_layers, [15; 256], true);
        assert_eq!(
            Arc::as_ptr(&varying.sections[12]),
            varying_ptr,
            "matching uniform light on a non-internable section must not be COW-cloned"
        );
        drop(held_varying);

        // No-sky dimension with already-dark Uniform(0) sections performs zero COW clones.
        let mut dark = Chunk::empty(0, 0);
        let empty_layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        light_from_layers(&mut dark, &empty_layers, [0; 256], false);
        let dark_ptrs: Vec<_> = dark.sections.iter().map(Arc::as_ptr).collect();
        light_from_layers(&mut dark, &empty_layers, [0; 256], false);
        assert_eq!(
            dark_ptrs,
            dark.sections.iter().map(Arc::as_ptr).collect::<Vec<_>>()
        );
    }

    #[test]
    fn release_scratch_frees_light_and_relight_scratch() {
        let mut w = world(|c| {
            c.set(8, 0, 8, TORCH);
        });
        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(8, 0, 8, AIR);
        let mut changed = LightChanges::default();
        relight(&mut w, &tables(), true, &[(8, 0, 8)], false, &mut changed);

        // `relight` must never retain `Arc<Section>` slots in thread-local scratch.
        RELIGHT_SCRATCH.with_borrow_mut(|scratch| {
            assert!(scratch.region.slots.is_empty());
            assert!(scratch.region.index.is_empty());
            scratch.queues.decrease.resize(32_000, ((0, 0, 0), 0));
            scratch.queues.cleared.resize(32_000, (0, 0, 0));
            scratch.queues.increase[0].resize(32_000, IncreaseEntry::new((0, 0, 0), ALL_DIRS_U8));
            scratch.queues.increase[13].resize(32_000, IncreaseEntry::new((0, 0, 0), ALL_DIRS_U8));
            scratch.sky_seeds.resize(32_000, (0, 0, 0));
            scratch.clear();
            assert!(scratch.queues.decrease.capacity() < 32_000);
            assert!(scratch.queues.cleared.capacity() < 32_000);
            assert!(scratch.queues.increase[0].capacity() < 32_000);
            assert!(scratch.queues.increase[13].capacity() < 32_000);
            assert!(scratch.sky_seeds.capacity() < 32_000);
        });

        release_scratch();
        assert!(scratch_pool().kept.len() <= kept_scratch());
        RELIGHT_SCRATCH.with_borrow(|scratch| {
            assert_eq!(scratch.region.slots.capacity(), 0);
            assert_eq!(scratch.region.index.capacity(), 0);
            assert_eq!(scratch.queues.decrease.capacity(), 0);
            assert_eq!(scratch.queues.cleared.capacity(), 0);
            assert!(scratch.queues.increase.iter().all(|b| b.capacity() == 0));
            assert_eq!(scratch.queues.sources.capacity(), 0);
            assert_eq!(scratch.sky_seeds.capacity(), 0);
        });
    }

    #[test]
    fn light_chunk_with_scratch_matches_light_chunk_across_reuses() {
        let t = rich_tables();
        let mut scratch = LightScratch::new();
        for (layout, sky_light) in [
            (ColumnLayout::new(-32, 64).unwrap(), true),
            (ColumnLayout::VANILLA, true),
            (ColumnLayout::new(-32, 64).unwrap(), false),
        ] {
            let mut chunks = Vec::new();
            for cz in -1..=1 {
                for cx in -1..=1 {
                    let mut c = Chunk::with_layout(cx, cz, layout);
                    for i in 0..256 {
                        c.set(i & 15, 0, i >> 4, STONE);
                    }
                    // Overhang creating `deepest > own` with both `down_bit` (water at y=1)
                    // and horizontal sky-seed bits, plus top-of-section (y=15) slabs.
                    for x in 6..11 {
                        for z in 6..11 {
                            c.set(x, 10, z, STONE);
                        }
                    }
                    c.set(5, 1, 8, WATER);
                    c.set(5, 2, 8, WATER);
                    c.set(4, 1, 4, TORCH);
                    c.set(5, 1, 4, SLAB);
                    c.set(6, 1, 4, TOP_SLAB);
                    c.set(7, 2, 7, WATER);
                    c.set(3, 15, 3, SLAB);
                    c.set(4, 15, 3, TOP_SLAB);
                    c.set(5, 15, 3, WATER);
                    chunks.push(c);
                }
            }
            let region: [[Option<&Chunk>; 3]; 3] =
                std::array::from_fn(|dz| std::array::from_fn(|dx| Some(&chunks[dz * 3 + dx])));
            let direct = light_chunk_with_scratch(
                &region,
                &t,
                sky_light,
                &mut scratch,
                horizon_simd::Isa::detect(),
            );
            let want = old_light_chunk(&region, &t, sky_light);
            assert_eq!(direct.len(), want.len());
            for (si, (g, w)) in direct.iter().zip(&want).enumerate() {
                for i in 0..4096 {
                    assert_eq!(
                        g.get(i),
                        w.get(i),
                        "sky={sky_light} sec={si} cell={i}: got {:#04x}, want {:#04x}",
                        g.get(i),
                        w.get(i)
                    );
                }
            }
        }
    }

    /// Four chunks lit at once get the light each gets on its own, with sources, water, slabs,
    /// roofs, missing chunks and columns of other heights around them.
    #[test]
    fn four_chunks_at_once_get_the_light_of_each_alone() {
        let t = rich_tables();
        let mut scratch = LightScratch::new();
        let isa = horizon_simd::Isa::detect();
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 20) % n
        };
        for round in 0..12 {
            let layout = ColumnLayout::new(-32, 96).unwrap();
            let chunks: Vec<Option<Chunk>> = (0..16)
                .map(|i| {
                    let mut c = Chunk::with_layout(i % 4, i / 4, layout);
                    let top = [0, 20, 45][random(3) as usize];
                    for cell in 0..256 {
                        c.set(cell & 15, 0, cell >> 4, STONE);
                        // A roof with holes, for light that comes in from the side.
                        if random(8) != 0 {
                            c.set(cell & 15, top, cell >> 4, STONE);
                        }
                    }
                    for _ in 0..200 {
                        let block = [STONE, TORCH, SLAB, TOP_SLAB, WATER][random(5) as usize];
                        let (x, z) = (random(16) as i32, random(16) as i32);
                        c.set(x, random(top as u64 + 3) as i32, z, block);
                    }
                    (round % 3 != 2 || random(6) != 0 || [5, 6, 9, 10].contains(&i)).then_some(c)
                })
                .collect();
            let region: [[Option<&Chunk>; 4]; 4] =
                std::array::from_fn(|z| std::array::from_fn(|x| chunks[z * 4 + x].as_ref()));
            let sky = round % 4 != 3;
            let four: [_; 4] = light_chunks_with_scratch(&region, &t, sky, &mut scratch, isa);
            for (i, got) in four.iter().enumerate() {
                let alone: [[_; 3]; 3] =
                    std::array::from_fn(|z| std::array::from_fn(|x| region[z + i / 2][x + i % 2]));
                let want = light_chunk_with_scratch(&alone, &t, sky, &mut scratch, isa);
                assert_eq!(got.len(), want.len());
                for (section, (got, want)) in got.iter().zip(&want).enumerate() {
                    assert!(
                        light_exact_eq(got, want),
                        "round {round} chunk {i} section {section}"
                    );
                }
            }
        }
    }

    #[test]
    fn relight_shaped_skip_and_multi_cleared_boundary_matches_reference() {
        let t = rich_tables();
        let layout = ColumnLayout::new(-32, 64).unwrap();
        for force in [false, true] {
            let mut w_new = lit_world(layout, &t, |c| {
                // Surviving bright corner cell at (8, 5, 8) (torch) bordered on two axes
                // by two cells (9, 5, 8) and (8, 5, 9) whose removal clears both neighbours
                // simultaneously, plus adjacent shaped slabs in a separate section (y=16).
                c.set(8, 5, 8, TORCH);
                c.set(9, 5, 8, TORCH);
                c.set(8, 5, 9, TORCH);
                c.set(8, 16, 8, SLAB);
                c.set(9, 16, 8, TOP_SLAB);
                c.set(10, 16, 8, TORCH);
            });
            let mut w_ref = w_new.clone();

            // Remove the two torches bordering the surviving lit cell (8, 5, 8) and edit
            // beside the shaped slabs in the upper section.
            let edits = [
                (9, 5, 8, AIR),
                (8, 5, 9, AIR),
                (10, 16, 8, AIR),
                (9, 16, 8, SLAB),
            ];
            let positions: Vec<Pos> = edits.iter().map(|&(x, y, z, _)| (x, y, z)).collect();
            for world in [&mut w_new, &mut w_ref] {
                let c = Arc::make_mut(world.get_mut(&(0, 0)).unwrap());
                for &(x, y, z, st) in &edits {
                    c.set(x & 15, y, z & 15, st);
                }
            }

            let mut changed = LightChanges::default();
            relight(&mut w_new, &t, true, &positions, force, &mut changed);
            reference_relight(&mut w_ref, &t, true, &positions, force);

            for (&key, new_chunk) in &w_new {
                let ref_chunk = &w_ref[&key];
                for (si, (ns, rs)) in new_chunk
                    .sections
                    .iter()
                    .zip(&ref_chunk.sections)
                    .enumerate()
                {
                    for i in 0..4096 {
                        assert_eq!(
                            ns.light(i),
                            rs.light(i),
                            "force={force} chunk={key:?} sec={si} cell={i}: new={:#04x}, ref={:#04x}",
                            ns.light(i),
                            rs.light(i)
                        );
                    }
                }
            }

            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| w_new.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
            });
            let full = light_chunk(&region, &t, true);
            for (si, s) in full.iter().enumerate() {
                for i in 0..4096 {
                    assert_eq!(
                        w_new[&(0, 0)].sections[si].light(i),
                        s.get(i),
                        "full light mismatch force={force} sec={si} cell={i}"
                    );
                }
            }
        }
    }

    /// The prepared client resources, when this checkout has them.
    fn resources() -> Option<std::path::PathBuf> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        root.join("occlusion.nbt").is_file().then_some(root)
    }

    /// One `occlusion.nbt` decode feeds both the light tables and the face
    /// visibility: each answers exactly what its own decode answered before.
    #[test]
    fn a_shared_occlusion_table_builds_the_same_light_and_visibility() {
        let Some(root) = resources() else {
            return;
        };
        let registry = horizon_world::level::data::load_registry(&root).unwrap();
        let facts = crate::blocks::BlockFacts::load(&root, &registry).unwrap();
        let occlusion = crate::models::load_occlusion(&root, &registry).unwrap();

        let plain_visibility = crate::models::load_visibility(&root, &registry).unwrap();
        let shared_visibility =
            crate::models::load_visibility_with_occlusion(&root, &occlusion).unwrap();
        for id in 0..registry.len() {
            let state = BlockStateId(id as u32);
            for direction in Direction::ALL {
                let face = |visibility: &horizon_world::block_render::FaceVisibility| {
                    visibility
                        .occlusion_face(state, direction)
                        .map(|(id, _)| id)
                };
                assert_eq!(
                    face(&plain_visibility),
                    face(&shared_visibility),
                    "{state:?} {direction:?}"
                );
            }
        }

        let plain = LightTables::load(&root, &registry, &facts).unwrap();
        let shared = LightTables::load_with_occlusion(&occlusion, &facts).unwrap();
        let cells = |tables: &LightTables| {
            tables
                .cells
                .iter()
                .map(|c| (c.dampening, c.emission, c.dynamic, c.shaped, c.faces))
                .collect::<Vec<_>>()
        };
        assert_eq!(cells(&plain), cells(&shared));
        assert_eq!(plain.occludes, shared.occludes);
        assert_eq!((plain.faces, plain.types), (shared.faces, shared.types));
        assert_eq!(plain.info, shared.info);
        assert_eq!(plain.block_masks, shared.block_masks);
    }

    #[test]
    fn light_chunk_all_isas_bit_exact_edge_cases() {
        let layout = ColumnLayout::VANILLA;
        let min_y = layout.min_y();
        let max_y = min_y + (layout.sections() as i32) * 16 - 1;

        // Custom tables with:
        // 0 = air (0,0 unshaped)
        // 1 = stone (15,0 full)
        // 2 = glass/flower (0,0 unshaped — tests non-uniform all-sky-transparent fast skip)
        // 3 = water/leaves (2,0 unshaped)
        // 4 = bottom slab (0,0 shaped: Down=FULL, Up=EMPTY)
        // 5 = top slab (0,0 shaped: Down=EMPTY, Up=FULL)
        // 6 = stair / snow layer (0,0 shaped: Down=half, Up=half -> pairs occlude)
        // 7 = torch (0,14 unshaped)
        // 8 = dynamic emitter (0,0 dynamic=true)
        let cell = |dampening, emission, dynamic, faces: [u16; 6]| Cell {
            dampening,
            emission,
            dynamic,
            shaped: faces.iter().any(|f| *f != EMPTY),
            faces,
        };
        // Face shapes: 0=empty, 1=full, 2=half-a, 3=half-b (2+3 occludes, 2+2 does not).
        let mut occludes = vec![false; 16];
        for a in 0..4usize {
            for b in 0..4usize {
                occludes[a * 4 + b] = a == 1 || b == 1 || (a == 2 && b == 3) || (a == 3 && b == 2);
            }
        }
        let mut table_cells = vec![
            cell(0, 0, false, [EMPTY; 6]),
            cell(15, 0, false, [FULL; 6]),
            cell(0, 0, false, [EMPTY; 6]),
            cell(2, 0, false, [EMPTY; 6]),
            cell(0, 0, false, [FULL, EMPTY, 2, 2, 2, 2]),
            cell(0, 0, false, [EMPTY, FULL, 3, 3, 3, 3]),
            cell(0, 0, false, [2, 3, 2, 3, 2, 3]),
            cell(0, 14, false, [EMPTY; 6]),
            cell(0, 0, true, [EMPTY; 6]),
        ];
        // Add 300 filler states (dampening 0..3, some emitting, some shaped) to force a global
        // palette (`palette() == None`, >256 distinct states) in one test section.
        for extra in 0..300u32 {
            let damp = (extra % 4) as u8;
            let em = if extra % 64 == 0 { 11 } else { 0 };
            let faces = if extra % 37 == 0 {
                [FULL, EMPTY, 2, 2, 2, 2]
            } else {
                [EMPTY; 6]
            };
            table_cells.push(cell(damp, em, false, faces));
        }
        let tables = LightTables::from_parts(table_cells, occludes, 4);

        let check_all_isas = |label: &str, region: &[[Option<&Chunk>; 3]; 3]| {
            for sky_light in [true, false] {
                let expected = old_light_chunk(region, &tables, sky_light);
                for isa in horizon_simd::Isa::supported_list() {
                    let mut scratch = LightScratch::new();
                    let got =
                        light_chunk_with_scratch(region, &tables, sky_light, &mut scratch, isa);
                    assert_eq!(got.len(), expected.len(), "{label} sky={sky_light} {isa:?}");
                    for (si, (g, e)) in got.iter().zip(&expected).enumerate() {
                        for i in 0..4096 {
                            assert_eq!(
                                g.get(i),
                                e.get(i),
                                "{label} sky={sky_light} {isa:?} sec={si} cell={i}"
                            );
                        }
                    }
                }
            }
        };

        // Case 1: Completely empty chunks (`start_y == 0`), both all_present and missing neighbours.
        let empty = Chunk::with_layout(0, 0, layout);
        let all_empty = [[Some(&empty); 3]; 3];
        check_all_isas("all_empty_present", &all_empty);
        let sparse_empty = [
            [None, Some(&empty), None],
            [Some(&empty), Some(&empty), None],
            [None, None, Some(&empty)],
        ];
        check_all_isas("sparse_empty_missing", &sparse_empty);

        // Case 2: Rich terrain with missing chunks, top/bottom-of-section slabs, stairs, ceiling
        // shaped blocks at `max_y`, all-transparent non-uniform sections, global palette, and
        // DYNAMIC emitters.
        let mut chunks: Vec<Chunk> = Vec::with_capacity(9);
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                // Section 0: stone floor with open shafts + dynamic cells
                for lz in 0..16 {
                    for lx in 0..16 {
                        if (lx + lz) % 5 != 0 {
                            c.set(lx, min_y + 2, lz, 1);
                        }
                    }
                }
                // Section 2 (min_y + 32..48): non-uniform all-sky-transparent (air + state 2)
                for lx in 0..16 {
                    c.set(lx, min_y + 36, lx, 2);
                }
                // Section 3 (min_y + 48..64): bottom slab at ly=0 (min_y + 48) directly above
                // transparent section 2, plus top slab at ly=15 (min_y + 63) top-of-section!
                for lx in 0..8 {
                    c.set(lx, min_y + 48, 4, 4); // bottom slab blocks entry into transparent sec 2
                    c.set(lx + 8, min_y + 63, 4, 5); // top slab blocks entry into sec 3 from above
                }
                // Paired stairs (state 6) at y=min_y+55 / min_y+54
                for lx in 0..16 {
                    c.set(lx, min_y + 55, 8, 6);
                    if lx % 2 == 0 {
                        c.set(lx, min_y + 54, 8, 6);
                    }
                }
                // Unshaped dampening section 1 (min_y + 16..32) + torch
                for lx in 0..12 {
                    c.set(lx, min_y + 20, 6, 3);
                }
                c.set(7, min_y + 22, 7, 7);

                // Centre chunk also exercises:
                // - Section 4 (min_y + 64..80): global palette (>256 distinct states)
                // - World ceiling `max_y`: shaped bottom slab (`chunk_top == sections`, `start_y == h - 1`)
                if cx == 0 && cz == 0 {
                    for i in 0..270usize {
                        let lx = (i & 15) as i32;
                        let lz = ((i >> 4) & 15) as i32;
                        let ly = (i >> 8) as i32;
                        c.set(lx, min_y + 64 + ly, lz, 9 + i as u32);
                    }
                    assert!(
                        c.sections[4].blocks.palette().is_none(),
                        "section 4 must use global palette"
                    );
                    c.set(3, max_y, 3, 4);
                    c.set(4, max_y - 1, 3, 5);
                    c.set(5, max_y, 3, 1);
                }
                chunks.push(c);
            }
        }
        let full_region = [
            [Some(&chunks[0]), Some(&chunks[1]), Some(&chunks[2])],
            [Some(&chunks[3]), Some(&chunks[4]), Some(&chunks[5])],
            [Some(&chunks[6]), Some(&chunks[7]), Some(&chunks[8])],
        ];
        check_all_isas("rich_all_present_ceiling_global", &full_region);

        let partial_region = [
            [None, Some(&chunks[1]), Some(&chunks[2])],
            [Some(&chunks[3]), Some(&chunks[4]), None],
            [Some(&chunks[6]), None, Some(&chunks[8])],
        ];
        check_all_isas("rich_missing_neighbours_ceiling_global", &partial_region);

        // Case 3: DYNAMIC cells (state 8, `DYNAMIC` bit set) — `old_light_chunk` predates
        // `dynamic_emission`, so verify exact emission values AND cross-ISA bit-exact parity.
        let mut dyn_chunk = Chunk::with_layout(0, 0, layout);
        let dyn_y = min_y + 24;
        dyn_chunk.set(10, dyn_y, 10, 8);
        let dyn_cell = (((dyn_y - min_y) as u32 >> 4) << 12)
            | (((dyn_y - min_y) as u32 & 15) << 8)
            | (10u32 << 4)
            | 10u32;
        dyn_chunk.dynamic_emission.insert(dyn_cell, 13);
        dyn_chunk.set(2, dyn_y, 2, 8); // unmapped dynamic cell -> own emission 0
        let dyn_region = [
            [None, None, None],
            [None, Some(&dyn_chunk), None],
            [None, None, None],
        ];
        let mut ref_scratch = LightScratch::new();
        let dyn_scalar = light_chunk_with_scratch(
            &dyn_region,
            &tables,
            true,
            &mut ref_scratch,
            horizon_simd::Isa::Scalar,
        );
        let sec1 = &dyn_scalar[1];
        assert_eq!(sec1.get((8 << 8) | (10 << 4) | 10) & 0xF, 13);
        assert_eq!(sec1.get((8 << 8) | (10 << 4) | 11) & 0xF, 12);
        assert_eq!(sec1.get((8 << 8) | (2 << 4) | 2) & 0xF, 0);
        for isa in horizon_simd::Isa::supported_list() {
            let mut scratch = LightScratch::new();
            let got = light_chunk_with_scratch(&dyn_region, &tables, true, &mut scratch, isa);
            for (si, (g, e)) in got.iter().zip(&dyn_scalar).enumerate() {
                for i in 0..4096 {
                    assert_eq!(g.get(i), e.get(i), "dynamic {isa:?} sec={si} cell={i}");
                }
            }
        }
    }

    /// More cell configurations than a cell's type has bits for: those past the limit let light
    /// through, and never spill into the emission beside the type.
    #[test]
    fn configurations_past_the_limit_leave_the_emission_alone() {
        let cells: Vec<Cell> = (0..MAX_TYPES as u16 + 50)
            .map(|n| Cell {
                dampening: 3,
                emission: 0,
                dynamic: false,
                shaped: n > 0,
                faces: [n % 2, n / 2 % 2, n >> 2, 0, 0, 0],
            })
            .collect();
        let faces = cells.iter().map(|c| c.faces[2]).max().unwrap() as usize + 1;
        let mut tables = LightTables {
            cells,
            occludes: vec![true; faces * faces],
            faces,
            types: 1,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.cells[0].dampening = 0;
        tables.rebuild_cache();
        assert!(
            tables.info.iter().all(|i| i >> 16 == 0),
            "no light is given"
        );
        assert_eq!(tables.types, MAX_TYPES);
        assert_eq!(tables.info[MAX_TYPES - 1] >> 4, MAX_TYPES as u32 - 1);
        assert_eq!(tables.info[MAX_TYPES + 7], 3, "past the limit");
    }
}
