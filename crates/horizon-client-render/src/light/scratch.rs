use super::*;

// Bit-packed BFS coordinates and 6-bit direction mask for `light_chunk`:
// dirs in bits 26..32, y in bits 12..26 (up to 16384), z in bits 6..12, x in bits 0..6.
// Avoids non-power-of-two divisions/modulos (/ 2304, % 2304, / 48, % 48) in `spread`,
// and skips reverse/already-lit directions without extra queue memory.
pub(super) const Y_SHIFT: u32 = 12;
pub(super) const Z_SHIFT: u32 = 6;
pub(super) const DIR_SHIFT: u32 = 26;
pub(super) const POS_MASK: u32 = (1 << DIR_SHIFT) - 1;
pub(super) const Y_MASK: u32 = (1 << (DIR_SHIFT - Y_SHIFT)) - 1;
pub(super) const Y_STEP: u32 = 1 << Y_SHIFT;
pub(super) const Z_STEP: u32 = 1 << Z_SHIFT;
pub(super) const X_STEP: u32 = 1;

pub(super) const DIR_DOWN: u32 = 1 << 0;
pub(super) const DIR_UP: u32 = 1 << 1;
pub(super) const DIR_NORTH: u32 = 1 << 2;
pub(super) const DIR_SOUTH: u32 = 1 << 3;
pub(super) const DIR_WEST: u32 = 1 << 4;
pub(super) const DIR_EAST: u32 = 1 << 5;
pub(super) const ALL_DIRS: u32 = 0x3F;

pub(super) const DIR_DOWN_BIT: u32 = DIR_DOWN << DIR_SHIFT;
pub(super) const DIR_UP_BIT: u32 = DIR_UP << DIR_SHIFT;
pub(super) const DIR_NORTH_BIT: u32 = DIR_NORTH << DIR_SHIFT;
pub(super) const DIR_SOUTH_BIT: u32 = DIR_SOUTH << DIR_SHIFT;
pub(super) const DIR_WEST_BIT: u32 = DIR_WEST << DIR_SHIFT;
pub(super) const DIR_EAST_BIT: u32 = DIR_EAST << DIR_SHIFT;

/// Packed `relight_layer` increase-queue flags: bits 0..6 are propagation
/// directions (`1 << d`), and bit 6 (`FROM_SHAPED`) marks cells that may have
/// a non-empty occlusion shape (`packed >= 16`) so `from_p` is lazily decoded
/// only when needed.
pub(super) const ALL_DIRS_U8: u8 = 0x3F;
pub(super) const DIR_DOWN_U8: u8 = 1 << 0;
pub(super) const DIR_UP_U8: u8 = 1 << 1;
pub(super) const FROM_SHAPED: u8 = 1 << 6;

#[inline(always)]
pub(super) const fn pack_pos(x: usize, y: usize, z: usize) -> u32 {
    pack_pos_dir(x, y, z, ALL_DIRS)
}

#[inline(always)]
pub(super) const fn pack_pos_dir(x: usize, y: usize, z: usize, dirs: u32) -> u32 {
    (dirs << DIR_SHIFT) | ((y as u32) << Y_SHIFT) | ((z as u32) << Z_SHIFT) | (x as u32)
}

/// [`steps_to_inner`] of a column whose chunk is missing: more than any light level.
pub(super) const NO_COLUMN: u8 = u8::MAX;

/// Horizontal steps from a column of a region `w` wide to the nearest column of its inner chunks
/// (all but the outermost ring), 0 inside them. Every step costs light at least one level, so light
/// of `level` in this column can show in the inner chunks, the only ones that are returned, only
/// while `level` is more than this.
pub(super) const fn steps_to_inner(x: usize, z: usize, w: usize) -> u8 {
    pub(super) const fn along(v: usize, w: usize) -> usize {
        16usize.saturating_sub(v) + v.saturating_sub(w - 17)
    }
    (along(x, w) + along(z, w)) as u8
}

pub(crate) struct LightScratch {
    pub(super) states: Vec<u16>,
    // Same nibbles as the finished column: sky above block.
    pub(super) light: Vec<u8>,
    /// 14 descending level buckets (index `level - 2` for `level` in `2..=15`), reused across
    /// the independent block-light and sky-light passes.
    pub(super) buckets: [Vec<u32>; 14],
    /// Per column of the region, its [`steps_to_inner`].
    pub(super) away: Vec<u8>,
    pub(super) lowest: Vec<i32>,
    /// Per-chunk, per-section sky-scan metadata (`SECTION_ALL_SKY_TRANSPARENT` /
    /// `SECTION_ANY_SHAPED`), indexed as `chunk_idx * top_section + si`.
    pub(super) section_flags: Vec<u8>,
    /// What `states_of` keeps between sections.
    pub(super) section: SectionScratch,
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
    pub(super) fn clear_queues(&mut self) {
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
pub(super) struct SectionScratch {
    /// Unpacked `u32` light info for emitting sections; non-emitting sections alias the first
    /// 4,096 `u16` elements via `bytemuck::cast_slice_mut` with zero extra heap allocation.
    pub(super) stage32: Box<[u32; 4096]>,
    pub(super) info: Vec<u32>,
    pub(super) info16: Vec<u16>,
    pub(super) emit_masks: [u16; 256],
}
impl SectionScratch {
    pub(super) fn new() -> Self {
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
pub(super) struct ScratchPool {
    pub(super) kept: Vec<LightScratch>,
    /// The fewest that lay unused at any time since the last trim.
    pub(super) unused: usize,
    /// Jobs left until the next trim.
    pub(super) until_trim: u32,
}

pub(super) static SCRATCH_POOL: std::sync::Mutex<ScratchPool> =
    std::sync::Mutex::new(ScratchPool::new());

/// After this many jobs the pool frees the scratches that none of them needed: a burst that lights
/// on every worker at once keeps reusing one for each, and the pool shrinks again after it.
pub(super) const SCRATCH_TRIM_JOBS: u32 = 32;

/// How many scratches the pool keeps at most: one per worker thread (at least 4). `worker_count` is
/// read once and cached.
pub(super) fn kept_scratch() -> usize {
    horizon_threads::worker_count().max(4)
}

impl ScratchPool {
    pub(super) const fn new() -> Self {
        Self {
            kept: Vec::new(),
            unused: 0,
            until_trim: SCRATCH_TRIM_JOBS,
        }
    }

    /// Empties the pool and starts its trim count again: the count is of the scratches taken out
    /// here. Returns them, for the caller to drop once the pool is unlocked.
    pub(super) fn release(&mut self) -> Self {
        std::mem::replace(self, Self::new())
    }

    /// The scratch given back last, whose memory is the likeliest to be in the CPU's cache.
    pub(super) fn take(&mut self) -> Option<LightScratch> {
        let taken = self.kept.pop();
        self.unused = self.unused.min(self.kept.len());
        taken
    }

    /// Takes a scratch back, unless the pool already keeps [`kept_scratch`]. Returns the ones to
    /// free, for the caller to drop once the pool is unlocked.
    pub(super) fn give(&mut self, scratch: LightScratch) -> Vec<LightScratch> {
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

pub(super) fn scratch_pool() -> std::sync::MutexGuard<'static, ScratchPool> {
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
    pub(super) static RELIGHT_SCRATCH: RefCell<RelightScratch> = RefCell::new(RelightScratch::new());
}

pub(super) struct RegionScratch {
    pub(super) slots: Vec<Slot>,
    pub(super) index: FxHashMap<Pos, u32>,
}

impl RegionScratch {
    pub(super) fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: FxHashMap::default(),
        }
    }

    pub(super) fn clear(&mut self) {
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
pub(super) struct IncreaseEntry {
    pub(super) pos: Pos,
    pub(super) flags: u8,
}

impl IncreaseEntry {
    #[inline(always)]
    pub(super) const fn new(pos: Pos, flags: u8) -> Self {
        Self { pos, flags }
    }
}

pub(super) struct RelightQueues {
    pub(super) decrease: VecDeque<(Pos, u8)>,
    pub(super) cleared: Vec<Pos>,
    /// 14 descending level buckets (index `level - 2` for `level` in `2..=15`).
    pub(super) increase: [Vec<IncreaseEntry>; 14],
    pub(super) sources: FxHashMap<(i32, i32), i32>,
}

impl RelightQueues {
    pub(super) fn new() -> Self {
        Self {
            decrease: VecDeque::new(),
            cleared: Vec::new(),
            increase: std::array::from_fn(|_| Vec::new()),
            sources: FxHashMap::default(),
        }
    }

    pub(super) fn clear(&mut self) {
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

pub(super) struct RelightScratch {
    pub(super) region: RegionScratch,
    pub(super) queues: RelightQueues,
    pub(super) sky_seeds: Vec<Pos>,
}

impl RelightScratch {
    pub(super) fn new() -> Self {
        Self {
            region: RegionScratch::new(),
            queues: RelightQueues::new(),
            sky_seeds: Vec::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        const MAX_CAPACITY: usize = 16_384;
        self.region.clear();
        self.queues.clear();
        self.sky_seeds.clear();
        if self.sky_seeds.capacity() > MAX_CAPACITY {
            self.sky_seeds.shrink_to(MAX_CAPACITY);
        }
    }
}
