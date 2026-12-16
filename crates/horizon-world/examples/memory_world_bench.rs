//! Deterministic in-process memory bench for world/chunk storage.
//!
//! ```sh
//! cargo build --release --locked -p horizon-world --example memory_world_bench
//! ./target/release/examples/memory_world_bench --json
//! ./target/release/examples/memory_world_bench --json --small   # for valgrind massif/callgrind
//! ```
//!
//! A counting `GlobalAlloc` records, per phase, allocation/deallocation
//! counts, allocation bytes, peak live bytes and live bytes before/after the
//! retained data is dropped. Every phase also folds all of its contents into
//! an FNV-1a hash; the whole suite runs at least twice in-process and exits
//! non-zero if any phase hash differs between passes, so the identical hash
//! is the output oracle for later optimisation PRs. RSS (`VmRSS`/`VmHWM`)
//! comes from `/proc/self/status` on Linux. Fixed seed, no game data.
//!
//! Uncovered (not reachable cheaply without game data or files): region
//! files (`region::RegionFile` is file-backed), the level/server chunk map,
//! light engines and POI storage.

use horizon_core::{
    nbt::Tag,
    position::{BlockPos, ChunkPos},
    storage::PackedStorage,
    ticks::{ChunkTicks, SavedTick, ScheduledTick, TickPriority, TickTypeId},
};
use horizon_world::{
    DATA_VERSION,
    chunk::{BlockSection, PalettedContainer},
    heightmap::{Heightmap, HeightmapType},
    registry::{BlockRegistry, BlockStateId},
    worldgen::biome_chunk::BiomeChunk,
};
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    process::ExitCode,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

// --- counting allocator -----------------------------------------------------

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() > 0 {
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
            if new_size >= layout.size() {
                let live = LIVE_BYTES.fetch_add(new_size - layout.size(), Ordering::Relaxed)
                    + (new_size - layout.size());
                PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Zero the per-phase counters and re-baseline "live" at whatever is
/// currently retained (fixtures, the synthetic registry). `LIVE_BYTES` itself
/// is never reset, so deltas stay accurate across phases.
fn reset_counters() -> u64 {
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    DEALLOC_COUNT.store(0, Ordering::Relaxed);
    let live = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(live, Ordering::Relaxed);
    live as u64
}

fn live_bytes() -> u64 {
    LIVE_BYTES.load(Ordering::Relaxed) as u64
}

/// `/proc/self/status` RSS, in KiB: `(VmRSS, VmHWM)`, zeros off Linux.
fn rss() -> (u64, u64) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let mut rss = 0u64;
    let mut hwm = 0u64;
    for line in status.lines() {
        if let Some(v) = line.strip_prefix("VmRSS:") {
            rss = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("VmHWM:") {
            hwm = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    (rss, hwm)
}

// --- deterministic hashing ---------------------------------------------------

struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn byte(&mut self, b: u8) {
        self.0 ^= u64::from(b);
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn bytes(&mut self, bs: &[u8]) {
        for &b in bs {
            self.byte(b);
        }
    }
    fn u64v(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn u32v(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn usizev(&mut self, v: usize) {
        self.u64v(v as u64);
    }
    fn i32v(&mut self, v: i32) {
        self.bytes(&v.to_le_bytes());
    }
    fn tag(&mut self, tag: &Tag) {
        match tag {
            Tag::End => self.byte(0),
            Tag::Byte(v) => {
                self.byte(1);
                self.byte(*v as u8);
            }
            Tag::Short(v) => {
                self.byte(2);
                self.bytes(&v.to_le_bytes());
            }
            Tag::Int(v) => {
                self.byte(3);
                self.i32v(*v);
            }
            Tag::Long(v) => {
                self.byte(4);
                self.u64v(*v as u64);
            }
            Tag::Float(v) => {
                self.byte(5);
                self.u32v(*v);
            }
            Tag::Double(v) => {
                self.byte(6);
                self.u64v(*v);
            }
            Tag::ByteArray(v) => {
                self.byte(7);
                self.usizev(v.len());
                self.bytes(v);
            }
            Tag::String(s) => {
                self.byte(8);
                self.usizev(s.0.len());
                for u in &s.0 {
                    self.bytes(&u.to_le_bytes());
                }
            }
            Tag::List(v) => {
                self.byte(9);
                self.usizev(v.len());
                for t in v {
                    self.tag(t);
                }
            }
            Tag::Compound(m) => {
                // BTreeMap: sorted key order, deterministic across processes.
                self.byte(10);
                self.usizev(m.len());
                for (k, v) in m {
                    self.usizev(k.0.len());
                    for u in &k.0 {
                        self.bytes(&u.to_le_bytes());
                    }
                    self.tag(v);
                }
            }
            Tag::IntArray(v) => {
                self.byte(11);
                self.usizev(v.len());
                for x in v {
                    self.i32v(*x);
                }
            }
            Tag::LongArray(v) => {
                self.byte(12);
                self.usizev(v.len());
                for x in v {
                    self.u64v(*x as u64);
                }
            }
        }
    }
}

/// Cell pattern over `distinct` values (distinct is a power of two). The odd
/// multiplier is a bijection modulo any power of two, so every palette slot
/// is used exactly when `cells >= distinct`.
fn pattern(index: usize, salt: usize, distinct: usize) -> usize {
    ((index as u64 * 1021 + salt as u64 * 131 + 13) % distinct as u64) as usize
}

// --- phase bookkeeping --------------------------------------------------------

struct Phase {
    name: String,
    items: u64,
    hash: u64,
    baseline_live_bytes: u64,
    peak_live_bytes: u64,
    live_before_drop_bytes: u64,
    live_after_drop_bytes: u64,
    alloc_count: u64,
    alloc_bytes: u64,
    dealloc_count: u64,
    elapsed_ms: f64,
    rss_kib: u64,
    vmhwm_kib: u64,
    extra: Value,
}

impl Phase {
    fn peak_delta(&self) -> u64 {
        self.peak_live_bytes
            .saturating_sub(self.baseline_live_bytes)
    }
    fn to_json(&self) -> Value {
        let peak_delta = self.peak_delta();
        json!({
            "name": self.name,
            "items": self.items,
            "hash": format!("{:016x}", self.hash),
            "alloc_count": self.alloc_count,
            "alloc_bytes": self.alloc_bytes,
            "dealloc_count": self.dealloc_count,
            "baseline_live_bytes": self.baseline_live_bytes,
            "peak_live_bytes": self.peak_live_bytes,
            "peak_delta_bytes": peak_delta,
            "live_before_drop_bytes": self.live_before_drop_bytes,
            "live_before_drop_delta_bytes":
                self.live_before_drop_bytes as i128 - self.baseline_live_bytes as i128,
            "live_after_drop_bytes": self.live_after_drop_bytes,
            "live_after_drop_delta_bytes":
                self.live_after_drop_bytes as i128 - self.baseline_live_bytes as i128,
            "bytes_per_item_peak_delta":
                if self.items > 0 { peak_delta as f64 / self.items as f64 } else { 0.0 },
            "elapsed_ms": self.elapsed_ms,
            "rss_kib": self.rss_kib,
            "vmhwm_kib": self.vmhwm_kib,
            "extra": self.extra,
        })
    }
}

/// Snapshot taken while the phase data is still alive.
struct Snap {
    baseline: u64,
    peak: u64,
    live_before_drop: u64,
    alloc_count: u64,
    alloc_bytes: u64,
    dealloc_count: u64,
    elapsed_ms: f64,
}

fn snap(baseline: u64, start: Instant) -> Snap {
    Snap {
        baseline,
        peak: PEAK_BYTES.load(Ordering::Relaxed) as u64,
        live_before_drop: live_bytes(),
        alloc_count: ALLOC_COUNT.load(Ordering::Relaxed) as u64,
        alloc_bytes: ALLOC_BYTES.load(Ordering::Relaxed) as u64,
        dealloc_count: DEALLOC_COUNT.load(Ordering::Relaxed) as u64,
        elapsed_ms: start.elapsed().as_secs_f64() * 1e3,
    }
}

/// Call after the phase data has been dropped. The `extra` report value is
/// built only after live bytes are read, so retaining the report itself does
/// not pollute `live_after_drop` (it becomes part of the next baseline).
/// RSS is read last so its allocation cannot pollute this phase either.
fn finish(name: &str, items: u64, hash: u64, s: Snap, extra: impl FnOnce() -> Value) -> Phase {
    let live_after_drop = live_bytes();
    let extra = extra();
    let (rss_kib, vmhwm_kib) = rss();
    Phase {
        name: name.to_string(),
        items,
        hash,
        baseline_live_bytes: s.baseline,
        peak_live_bytes: s.peak,
        live_before_drop_bytes: s.live_before_drop,
        live_after_drop_bytes: live_after_drop,
        alloc_count: s.alloc_count,
        alloc_bytes: s.alloc_bytes,
        dealloc_count: s.dealloc_count,
        elapsed_ms: s.elapsed_ms,
        rss_kib,
        vmhwm_kib,
        extra,
    }
}

// --- fixtures (built before any phase; retained as baseline) ------------------

const SEED: u64 = 0x51ab_9e37_79b9_7f4a;
const SECTION_CELLS: usize = 4096;
const BIOME_CELLS: usize = 64;

fn block_tag(id: usize) -> Tag {
    Tag::compound([
        (
            "id",
            Tag::String(format!("bench:block_{}", id / 4).as_str().into()),
        ),
        (
            "properties",
            Tag::compound([
                (
                    "facing",
                    Tag::String(["north", "south", "east", "west"][id % 4].into()),
                ),
                ("waterlogged", Tag::String("false".into())),
            ]),
        ),
    ])
}

fn biome_tag(id: usize) -> Tag {
    Tag::String(format!("bench:biome_{id}").as_str().into())
}

/// A synthetic registry with `states` single-state blocks, no game data.
fn build_registry(states: usize) -> BlockRegistry {
    let list: Vec<Tag> = (0..states)
        .map(|i| Tag::compound([("id", Tag::String(format!("minecraft:b{i}").as_str().into()))]))
        .collect();
    let defaults: std::collections::BTreeMap<_, _> = (0..states)
        .map(|i| {
            (
                horizon_core::nbt::JavaString::from(format!("minecraft:b{i}").as_str()),
                Tag::Int(i as i32),
            )
        })
        .collect();
    let tag = Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(list)),
        ("defaults", Tag::Compound(defaults)),
    ]);
    BlockRegistry::from_nbt(&tag).expect("synthetic registry")
}

// --- scale ---------------------------------------------------------------------

struct Scale {
    registry_states: usize,
    full_distinct: usize,
    ticks: usize,
    retained: &'static [usize],
    retained_biome_chunks: &'static [usize],
}

impl Scale {
    fn select(small: bool) -> Self {
        if small {
            Self {
                registry_states: 300,
                full_distinct: 256,
                ticks: 64,
                retained: &[8, 16, 32],
                retained_biome_chunks: &[2, 4, 8],
            }
        } else {
            Self {
                registry_states: 4100,
                full_distinct: 4096,
                ticks: 1024,
                retained: &[64, 256, 1024],
                retained_biome_chunks: &[4, 16, 64],
            }
        }
    }
}

// --- helpers to build/hash one resident or saved section ------------------------

fn hash_paletted(container: &PalettedContainer, cells: usize) -> u64 {
    let mut h = Fnv::new();
    h.usizev(container.palette_len());
    h.usizev(container.bits() as usize);
    for i in 0..cells {
        h.tag(container.get(i).expect("in-bounds cell"));
    }
    h.0
}

fn filled_paletted(
    values: &[Tag],
    cells: usize,
    min_bits: u8,
    distinct: usize,
    salt: usize,
) -> PalettedContainer {
    let mut c = PalettedContainer::uniform(values[0].clone(), cells, min_bits).expect("uniform");
    for i in 0..cells {
        c.set(i, values[pattern(i, salt, distinct)].clone())
            .expect("set");
    }
    assert_eq!(
        c.palette_len(),
        distinct,
        "pattern must use every palette slot"
    );
    c
}

fn build_paletted_set(values: &[Tag], distinct: usize, salt: usize) -> PalettedContainer {
    filled_paletted(values, SECTION_CELLS, 4, distinct, salt)
}

fn hash_block_section(section: &BlockSection<'_>) -> u64 {
    let mut h = Fnv::new();
    h.usizev(section.bits() as usize);
    for i in 0..SECTION_CELLS {
        h.u32v(section.get(i).expect("in-bounds cell").0);
    }
    h.0
}

fn filled_block_section(
    registry: &BlockRegistry,
    distinct: usize,
    salt: usize,
) -> BlockSection<'_> {
    let mut s = BlockSection::uniform(BlockStateId(0), registry).expect("uniform");
    for i in 0..SECTION_CELLS {
        s.set(i, BlockStateId(pattern(i, salt, distinct) as u32))
            .expect("set");
    }
    s
}

fn tick_pos(i: usize) -> BlockPos {
    BlockPos::new(
        (i % 16) as i32,
        ((i / 256) % 16 * 16) as i32,
        ((i / 16) % 16) as i32,
    )
}

fn priority(i: usize) -> TickPriority {
    [
        TickPriority::ExtremelyHigh,
        TickPriority::VeryHigh,
        TickPriority::High,
        TickPriority::Normal,
        TickPriority::Low,
        TickPriority::VeryLow,
        TickPriority::ExtremelyLow,
    ][i % 7]
}

/// Every `ScheduledTick` field, priority included: priority need not affect
/// heap order (trigger time usually decides it first), but the oracle must
/// still catch a schedule that stored the wrong priority.
fn hash_tick(h: &mut Fnv, t: ScheduledTick) {
    h.u32v(t.kind.0);
    h.i32v(t.pos.x);
    h.i32v(t.pos.y);
    h.i32v(t.pos.z);
    h.u64v(t.trigger_tick as u64);
    let priority = match t.priority {
        TickPriority::ExtremelyHigh => -3i64,
        TickPriority::VeryHigh => -2,
        TickPriority::High => -1,
        TickPriority::Normal => 0,
        TickPriority::Low => 1,
        TickPriority::VeryLow => 2,
        TickPriority::ExtremelyLow => 3,
    };
    h.u64v(priority as u64);
    h.u64v(t.sub_tick_order as u64);
}

// --- one suite pass --------------------------------------------------------------

fn run_suite(scale: &Scale, values: &[Tag], biomes: &[Tag]) -> (Vec<Phase>, u64) {
    let mut phases: Vec<Phase> = Vec::new();

    // Registry build is itself a phase; then an identical registry is kept
    // across the resident-section phases as baseline.
    let registry = {
        let baseline = reset_counters();
        let start = Instant::now();
        let reg = build_registry(scale.registry_states);
        let mut h = Fnv::new();
        h.usizev(reg.len());
        for id in 0..reg.len() {
            let state = reg.state(BlockStateId(id as u32)).expect("state");
            h.bytes(state.name.as_bytes());
            h.usizev(state.properties.len());
            for (k, v) in state.properties.iter() {
                h.bytes(k.as_bytes());
                h.bytes(v.as_bytes());
            }
        }
        let s = snap(baseline, start);
        let states = reg.len();
        let hash = h.0;
        // Keep this registry: it becomes the fixture below, so do not drop it
        // here; its allocations were still measured above. Rebuild identically
        // is unnecessary: hand it on. Live-after-drop therefore equals the
        // retained registry, which is exactly the next baseline.
        let p = finish(
            "registry_build",
            states as u64,
            hash,
            s,
            || json!({ "states": states, "retained_for_later_phases": true }),
        );
        phases.push(p);
        reg
    };

    // PalettedContainer (saved representation), block palette: min bits 4.
    for (name, distinct) in [
        ("paletted_uniform_singleton", 1usize),
        ("paletted_small_palette_4", 4),
        ("paletted_linear_palette_16", 16),
        ("paletted_bitpacked_64", 64),
    ] {
        let baseline = reset_counters();
        let start = Instant::now();
        let c = build_paletted_set(values, distinct, 1);
        let hash = hash_paletted(&c, SECTION_CELLS);
        let (palette_len, bits) = (c.palette_len(), c.bits());
        let s = snap(baseline, start);
        drop(c);
        phases.push(finish(name, SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": distinct, "palette_len": palette_len, "bits": bits, "entries": SECTION_CELLS, "min_bits": 4 })
        }));
    }

    // Single edit of a uniform section: grows palette 1 -> 2 and allocates storage.
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let mut c =
            PalettedContainer::uniform(values[0].clone(), SECTION_CELLS, 4).expect("uniform");
        c.set(123, values[1].clone()).expect("set");
        let hash = hash_paletted(&c, SECTION_CELLS);
        let (palette_len, bits) = (c.palette_len(), c.bits());
        let s = snap(baseline, start);
        drop(c);
        phases.push(finish("paletted_single_edit", SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": 2, "palette_len": palette_len, "bits": bits, "entries": SECTION_CELLS })
        }));
    }

    // Bit-packed full section: every cell a distinct palette entry.
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let c = build_paletted_set(values, scale.full_distinct, 2);
        let hash = hash_paletted(&c, SECTION_CELLS);
        let (palette_len, bits) = (c.palette_len(), c.bits());
        let s = snap(baseline, start);
        drop(c);
        let full = scale.full_distinct;
        phases.push(finish("paletted_bitpacked_full", SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": full, "palette_len": palette_len, "bits": bits, "entries": SECTION_CELLS, "min_bits": 4 })
        }));
    }

    // Saved encoding retained: to_nbt() tree on top of the container.
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let c = build_paletted_set(values, 64, 3);
        let tag = c.to_nbt();
        let mut h = Fnv::new();
        h.tag(&tag);
        let hash = h.0;
        let (palette_len, bits) = (c.palette_len(), c.bits());
        let s = snap(baseline, start);
        drop(tag);
        drop(c);
        phases.push(finish("paletted_to_nbt_64", SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": 64, "palette_len": palette_len, "bits": bits, "entries": SECTION_CELLS })
        }));
    }

    // Biome palettes: 64 quart cells per section, min bits 1.
    for (name, distinct) in [
        ("biome_paletted_uniform_64", 1usize),
        ("biome_paletted_bitpacked_64", 8),
    ] {
        let baseline = reset_counters();
        let start = Instant::now();
        let c = filled_paletted(biomes, BIOME_CELLS, 1, distinct, 5);
        let hash = hash_paletted(&c, BIOME_CELLS);
        let (palette_len, bits) = (c.palette_len(), c.bits());
        let s = snap(baseline, start);
        drop(c);
        phases.push(finish(name, BIOME_CELLS as u64, hash, s, || {
            json!({ "distinct": distinct, "palette_len": palette_len, "bits": bits, "entries": BIOME_CELLS, "min_bits": 1 })
        }));
    }

    // Resident BlockSection (numeric ids), against the synthetic registry.
    for (name, distinct) in [
        ("block_section_uniform", 1usize),
        ("block_section_small_palette_4", 4),
        ("block_section_bitpacked_64", 64),
    ] {
        let baseline = reset_counters();
        let start = Instant::now();
        let sct = filled_block_section(&registry, distinct, 7);
        let hash = hash_block_section(&sct);
        let heap = sct.heap_bytes();
        let heap_sum: usize = heap.iter().sum();
        let bits = sct.bits();
        let s = snap(baseline, start);
        drop(sct);
        phases.push(finish(name, SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": distinct, "bits": bits, "heap_bytes": heap, "heap_bytes_sum": heap_sum })
        }));
    }
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let mut sct = BlockSection::uniform(BlockStateId(0), &registry).expect("uniform");
        sct.set(123, BlockStateId(1)).expect("set");
        let hash = hash_block_section(&sct);
        let heap = sct.heap_bytes();
        let heap_sum: usize = heap.iter().sum();
        let bits = sct.bits();
        let s = snap(baseline, start);
        drop(sct);
        phases.push(finish("block_section_single_edit", SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": 2, "bits": bits, "heap_bytes": heap, "heap_bytes_sum": heap_sum })
        }));
    }
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let sct = filled_block_section(&registry, scale.full_distinct, 11);
        let hash = hash_block_section(&sct);
        let heap = sct.heap_bytes();
        let heap_sum: usize = heap.iter().sum();
        let bits = sct.bits();
        let s = snap(baseline, start);
        drop(sct);
        let full = scale.full_distinct;
        phases.push(finish("block_section_bitpacked_full", SECTION_CELLS as u64, hash, s, || {
            json!({ "distinct": full, "bits": bits, "heap_bytes": heap, "heap_bytes_sum": heap_sum })
        }));
    }

    // Dense quart-resolution biome chunk, as used by world generation.
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let mut chunk =
            BiomeChunk::<u16>::new(ChunkPos::new(0, 0), -64, 384, 0).expect("biome chunk");
        chunk
            .fill(-64, 319, |q| {
                Ok::<u16, String>(((q[0] * 7 + q[1] * 13 + q[2] * 17).rem_euclid(8)) as u16)
            })
            .expect("fill");
        let mut h = Fnv::new();
        let mut cells = 0u64;
        let mut sections = 0u64;
        for si in 0.. {
            let Some(sec) = chunk.section(si) else { break };
            sections += 1;
            for &v in sec {
                h.u32v(u32::from(v));
                cells += 1;
            }
        }
        let heap = chunk.heap_bytes();
        let hash = h.0;
        let s = snap(baseline, start);
        drop(chunk);
        phases.push(finish(
            "biome_chunk_dense",
            cells,
            hash,
            s,
            || json!({ "cells": cells, "heap_bytes": heap, "sections": sections }),
        ));
    }

    // Heightmap: one packed map for a chunk column.
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let hm = Heightmap::new(HeightmapType::WorldSurfaceWg, -64, 384).expect("heightmap");
        let mut h = Fnv::new();
        for &w in hm.raw_data() {
            h.u64v(w);
        }
        let (heap, words) = (hm.heap_bytes(), hm.raw_data().len());
        let hash = h.0;
        let s = snap(baseline, start);
        drop(hm);
        phases.push(finish(
            "heightmap_new",
            256,
            hash,
            s,
            || json!({ "heap_bytes": heap, "words": words }),
        ));
    }

    // Tick scheduler queues.
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let saved: Vec<SavedTick> = (0..scale.ticks)
            .map(|i| SavedTick {
                kind: TickTypeId(0),
                pos: tick_pos(i),
                delay: (i % 50) as i32,
                priority: priority(i),
            })
            .collect();
        let mut ticks = ChunkTicks::from_saved(saved);
        ticks.unpack(1000);
        let mut h = Fnv::new();
        h.usizev(ticks.count());
        for t in ticks.queued() {
            hash_tick(&mut h, *t);
        }
        let hash = h.0;
        let (count, queued) = (ticks.count(), ticks.queued().len());
        let s = snap(baseline, start);
        drop(ticks);
        phases.push(finish(
            "chunk_ticks_from_saved",
            scale.ticks as u64,
            hash,
            s,
            || json!({ "count": count, "queued": queued }),
        ));
    }
    {
        let baseline = reset_counters();
        let start = Instant::now();
        let mut ticks = ChunkTicks::default();
        let mut scheduled = 0u64;
        for i in 0..scale.ticks {
            let ok = ticks.schedule(ScheduledTick {
                kind: TickTypeId(1),
                pos: tick_pos(i),
                trigger_tick: 1000 + (i % 100) as i64,
                priority: priority(i),
                sub_tick_order: i as i64,
            });
            scheduled += u64::from(ok);
        }
        let mut h = Fnv::new();
        h.usizev(ticks.count());
        for t in ticks.queued() {
            hash_tick(&mut h, *t);
        }
        let hash = h.0;
        let count = ticks.count();
        let s = snap(baseline, start);
        drop(ticks);
        phases.push(finish(
            "chunk_ticks_schedule",
            scale.ticks as u64,
            hash,
            s,
            || json!({ "scheduled": scheduled, "count": count }),
        ));
    }

    // Retained sets: scaling of peak live bytes with section count.
    for &n in scale.retained {
        let name = format!("retained_paletted_sections_{n}");
        let baseline = reset_counters();
        let start = Instant::now();
        let mut sections: Vec<PalettedContainer> = Vec::new();
        for s in 0..n {
            let distinct = [1usize, 4, 16][s % 3];
            sections.push(build_paletted_set(values, distinct, s));
        }
        let mut h = Fnv::new();
        for c in &sections {
            h.u64v(hash_paletted(c, SECTION_CELLS));
        }
        let hash = h.0;
        let s = snap(baseline, start);
        drop(sections);
        phases.push(finish(
            &name,
            n as u64,
            hash,
            s,
            || json!({ "sections_per_chunk_equiv": 24 }),
        ));
    }
    for &n in scale.retained {
        let name = format!("retained_block_sections_{n}");
        let baseline = reset_counters();
        let start = Instant::now();
        let mut sections: Vec<BlockSection<'_>> = Vec::new();
        for s in 0..n {
            let distinct = [1usize, 4, 16][s % 3];
            sections.push(filled_block_section(&registry, distinct, s));
        }
        let mut h = Fnv::new();
        let mut heap_sum = 0u64;
        for sct in &sections {
            h.u64v(hash_block_section(sct));
            heap_sum += sct.heap_bytes().iter().sum::<usize>() as u64;
        }
        let hash = h.0;
        let s = snap(baseline, start);
        drop(sections);
        phases.push(finish(
            &name,
            n as u64,
            hash,
            s,
            || json!({ "heap_bytes_sum": heap_sum, "sections_per_chunk_equiv": 24 }),
        ));
    }
    for &n in scale.retained_biome_chunks {
        let name = format!("retained_biome_chunks_{n}");
        let baseline = reset_counters();
        let start = Instant::now();
        let mut chunks: Vec<BiomeChunk<u16>> = Vec::new();
        for s in 0..n {
            chunks.push(
                BiomeChunk::<u16>::new(ChunkPos::new(s as i32, 0), -64, 384, (s % 8) as u16)
                    .expect("biome chunk"),
            );
        }
        let mut h = Fnv::new();
        let mut heap_sum = 0u64;
        let mut cells = 0u64;
        for chunk in &chunks {
            heap_sum += chunk.heap_bytes() as u64;
            for si in 0.. {
                let Some(sec) = chunk.section(si) else { break };
                for &v in sec {
                    h.u32v(u32::from(v));
                    cells += 1;
                }
            }
        }
        let hash = h.0;
        let s = snap(baseline, start);
        drop(chunks);
        phases.push(finish(
            &name,
            n as u64,
            hash,
            s,
            || json!({ "heap_bytes_sum": heap_sum, "cells": cells }),
        ));
    }

    drop(registry);

    let mut h = Fnv::new();
    h.u64v(SEED);
    for p in &phases {
        h.bytes(p.name.as_bytes());
        h.u64v(p.items);
        h.u64v(p.hash);
    }
    (phases, h.0)
}

fn sizes() -> Value {
    json!({
        "PalettedContainer": std::mem::size_of::<PalettedContainer>(),
        "BlockSection": std::mem::size_of::<BlockSection<'static>>(),
        "BlockState": std::mem::size_of::<horizon_world::chunk::BlockState>(),
        "Tag": std::mem::size_of::<Tag>(),
        "PackedStorage": std::mem::size_of::<PackedStorage>(),
        "ChunkTicks": std::mem::size_of::<ChunkTicks>(),
        "SavedTick": std::mem::size_of::<SavedTick>(),
        "ScheduledTick": std::mem::size_of::<ScheduledTick>(),
        "BiomeChunk_u16": std::mem::size_of::<BiomeChunk<u16>>(),
        "Heightmap": std::mem::size_of::<Heightmap>(),
        "BlockRegistry": std::mem::size_of::<BlockRegistry>(),
    })
}

fn main() -> ExitCode {
    let mut as_json = false;
    let mut small = false;
    let mut repeats: usize = 2;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => as_json = true,
            "--small" => small = true,
            "--repeats" => {
                let Some(v) = args.next() else {
                    eprintln!("--repeats requires a positive integer");
                    return ExitCode::from(2);
                };
                match v.parse::<usize>() {
                    Ok(n) if n > 0 => repeats = n,
                    _ => {
                        eprintln!("--repeats requires a positive integer");
                        return ExitCode::from(2);
                    }
                }
            }
            "--help" | "-h" => {
                println!("usage: memory_world_bench [--json] [--small] [--repeats N]");
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("unknown argument {arg}");
                return ExitCode::from(2);
            }
        }
    }

    let scale = Scale::select(small);
    // Fixtures retained for the whole run (baseline for every phase).
    let values: Vec<Tag> = (0..4096).map(block_tag).collect();
    let biomes: Vec<Tag> = (0..8).map(biome_tag).collect();
    let (rss0_kib, _) = rss();

    // The hash oracle is computed at least twice in-process, always.
    let passes = repeats.max(2);
    let mut reference: Option<Vec<(String, u64)>> = None;
    let mut last: Vec<Phase> = Vec::new();
    let mut global_hash = 0u64;
    for pass in 0..passes {
        let (phases, hash) = run_suite(&scale, &values, &biomes);
        black_box(&phases);
        let hashes: Vec<(String, u64)> = phases.iter().map(|p| (p.name.clone(), p.hash)).collect();
        if let Some(expected) = &reference {
            if *expected != hashes {
                eprintln!(
                    "hash mismatch on pass {}: phase hashes differ from pass 0",
                    pass + 1
                );
                return ExitCode::from(3);
            }
        } else {
            reference = Some(hashes);
        }
        last = phases;
        global_hash = hash;
    }
    let (rss_kib, hwm_kib) = rss();

    if as_json {
        let phases: Vec<Value> = last.iter().map(Phase::to_json).collect();
        println!(
            "{}",
            json!({
                "benchmark": "memory_world_bench",
                "seed": format!("{SEED:#x}"),
                "small": small,
                "repeats_requested": repeats,
                "passes_run": passes,
                "hash": format!("{global_hash:016x}"),
                "sizes": sizes(),
                "rss_start_kib": rss0_kib,
                "rss_end_kib": rss_kib,
                "vmhwm_end_kib": hwm_kib,
                "uncovered": [
                    "region files (RegionFile is file-backed; needs an on-disk region file)",
                    "level/server chunk map and window structures (need a Level)",
                    "light engines and POI storage (need a Level)",
                ],
                "phases": phases,
            })
        );
    } else {
        println!(
            "memory_world_bench seed={SEED:#x} small={small} passes={passes} hash={global_hash:016x}"
        );
        println!(
            "{:<38} {:>7} {:>10} {:>12} {:>14} {:>14} {:>10} {:>9}",
            "phase", "items", "allocs", "alloc_B", "peak_delta_B", "live_after_d_B", "B/item", "ms"
        );
        for p in &last {
            println!(
                "{:<38} {:>7} {:>10} {:>12} {:>14} {:>14} {:>10.1} {:>9.3}",
                p.name,
                p.items,
                p.alloc_count,
                p.alloc_bytes,
                p.peak_delta(),
                p.live_after_drop_bytes as i128 - p.baseline_live_bytes as i128,
                if p.items > 0 {
                    p.peak_delta() as f64 / p.items as f64
                } else {
                    0.0
                },
                p.elapsed_ms,
            );
        }
        println!("rss_start_kib={rss0_kib} rss_end_kib={rss_kib} vmhwm_end_kib={hwm_kib}");
        println!("sizes={}", sizes());
    }
    ExitCode::SUCCESS
}
