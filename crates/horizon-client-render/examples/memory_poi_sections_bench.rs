//! Retained bytes of `PoiSections` at scale, measured with a counting
//! `GlobalAlloc` (requested bytes, deterministic), plus a content hash of
//! every query result as the correctness oracle: the hash must be identical
//! before and after any storage change, and is checked here against the
//! blocks actually placed.
//!
//! `cargo run --profile fast -p horizon-client-render --example memory_poi_sections_bench [-- --small] [--json]`
use horizon_client_render::{
    chunk::{Chunk, MIN_Y},
    poi_sections::PoiSections,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
};

static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);
static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            let live =
                LIVE.fetch_add(layout.size() as i64, Ordering::Relaxed) + layout.size() as i64;
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

fn live() -> i64 {
    LIVE.load(Ordering::Relaxed)
}
fn rss_kib() -> i64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

/// FNV-1a style mixing over everything a query returned.
struct Hasher(u64);
impl Hasher {
    fn feed(&mut self, v: u64) {
        self.0 ^= v;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        self.0 ^= v >> 32;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn kind(v: u32) -> Option<u8> {
    (v == 5 || v == 6).then_some(v as u8)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Zero,
    Sparse,
    Dense,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Zero => "zero",
            Mode::Sparse => "sparse",
            Mode::Dense => "dense",
        }
    }
}

/// One placed POI block: (section, block index in section, kind).
type Placed = (usize, u16, u8);

fn build(cols: usize, mode: Mode) -> (Vec<Arc<Chunk>>, Vec<Vec<Placed>>) {
    let side = cols.isqrt().max(1);
    let mut chunks = Vec::with_capacity(cols);
    let mut expected = Vec::with_capacity(cols);
    for i in 0..cols {
        let x = i % side;
        let z = i / side;
        let mut chunk = Arc::new(Chunk::empty(x as i32 - 8, z as i32 - 8));
        let mut placed: Vec<Placed> = Vec::new();
        let sections = chunk.sections.len();
        let put = |chunk: &mut Arc<Chunk>,
                   placed: &mut Vec<Placed>,
                   s: usize,
                   bx: i32,
                   by: i32,
                   bz: i32,
                   v: u32| {
            Arc::make_mut(chunk).set(bx, MIN_Y + (s as i32) * 16 + by, bz, v);
            placed.push((
                s,
                ((by as u16) << 8) | ((bz as u16) << 4) | bx as u16,
                v as u8,
            ));
        };
        match mode {
            Mode::Zero => {}
            Mode::Sparse => {
                // Two POIs in two sections, at column-varying in-section spots.
                let (bx, bz) = ((i % 16) as i32, ((i * 5) % 16) as i32);
                put(&mut chunk, &mut placed, 3, bx, 5, bz, 5);
                put(
                    &mut chunk,
                    &mut placed,
                    7,
                    (bx + 1) % 16,
                    9,
                    (bz + 3) % 16,
                    6,
                );
            }
            Mode::Dense => {
                for s in 0..sections {
                    let bx = (s % 16) as i32;
                    let bz = ((s * 3) % 16) as i32;
                    put(&mut chunk, &mut placed, s, bx, (s % 7) as i32, bz, 5);
                    put(
                        &mut chunk,
                        &mut placed,
                        s,
                        (bx + 5) % 16,
                        ((s * 2) % 11) as i32,
                        (bz + 7) % 16,
                        6,
                    );
                }
            }
        }
        placed.sort_unstable();
        chunks.push(chunk);
        expected.push(placed);
    }
    (chunks, expected)
}

struct Phase {
    name: String,
    cols: usize,
    retained: i64,
    peak: i64,
    allocs: u64,
    alloc_bytes: u64,
    after_drop: i64,
    rss_before_kib: i64,
    rss_after_kib: i64,
    hash: u64,
}

fn run_phase(mode: Mode, cols: usize) -> (Phase, usize) {
    let (chunks, expected) = build(cols, mode);
    let sections = chunks[0].sections.len();
    let top = MIN_Y + (sections as i32) * 16 - 1;
    let live0 = live();
    let rss0 = rss_kib();
    let allocs0 = ALLOC_COUNT.load(Ordering::Relaxed);
    let bytes0 = ALLOC_BYTES.load(Ordering::Relaxed);
    PEAK.store(live0, Ordering::Relaxed);

    let index = PoiSections::<u8>::default();
    let mut hash = Hasher(0xcbf2_9ce4_8422_2325);
    let mut mismatches = 0usize;
    let mut out: Vec<(i32, Arc<[(u16, u8)]>)> = Vec::new();
    // Query shapes: full height, a middle band, the top band. Each must agree
    // section-by-section with `get`, and both with the blocks placed.
    let ranges = [
        (MIN_Y, top),
        (MIN_Y + 32, MIN_Y + 32 * 4 - 1),
        (top - 47, top),
    ];
    for (ci, chunk) in chunks.iter().enumerate() {
        // Expected POIs per section, from the blocks placed.
        let mut owned: Vec<Vec<(u16, u8)>> = vec![Vec::new(); sections];
        for &(s, idx, k) in &expected[ci] {
            owned[s].push((idx, k));
        }
        for exp in &mut owned {
            exp.sort_unstable();
        }
        for &(y0, y1) in &ranges {
            index.column(chunk, MIN_Y, (y0, y1), kind, &mut out);
            hash.feed((ci as u64) << 8 | (y0 as u64 & 0xff));
            // The whole column result, bases included, against the placed
            // blocks in range: sections with no POIs are omitted, so a
            // section `column` dropped shows up as a missing entry here.
            let first = ((y0 - MIN_Y) >> 4) as usize;
            let last = ((y1 - MIN_Y) >> 4) as usize;
            let mut expected_in_range = (first..=last).filter(|&s| !owned[s].is_empty());
            for (base, pois) in &out {
                let Some(s) = expected_in_range.next() else {
                    mismatches += 1;
                    continue;
                };
                if *base != MIN_Y + s as i32 * 16 || &**pois != owned[s].as_slice() {
                    mismatches += 1;
                }
            }
            if expected_in_range.next().is_some() {
                mismatches += 1;
            }
            for (base, pois) in &out {
                hash.feed((*base as i64 as u64) << 16 | pois.len() as u64);
                for &(idx, k) in pois.iter() {
                    hash.feed(((idx as u64) << 8) | k as u64);
                }
                let s = ((base - MIN_Y) / 16) as usize;
                let one = index.get((chunk.x, s as i32, chunk.z), &chunk.sections[s], kind);
                if *one != **pois {
                    mismatches += 1;
                }
            }
        }
        // Every section through `get`, checked against the placed blocks.
        for (s, exp) in owned.iter().enumerate() {
            let got = index.get((chunk.x, s as i32, chunk.z), &chunk.sections[s], kind);
            hash.feed((s as u64) << 40 | got.len() as u64);
            for &(idx, k) in got.iter() {
                hash.feed(((idx as u64) << 8) | k as u64);
            }
            if *exp != *got {
                mismatches += 1;
            }
        }
    }
    drop(out);
    let retained = live() - live0;
    let peak = PEAK.load(Ordering::Relaxed) - live0;
    let rss1 = rss_kib();
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed) - allocs0;
    let alloc_bytes = ALLOC_BYTES.load(Ordering::Relaxed) - bytes0;
    drop(index);
    let after_drop = live() - live0;
    (
        Phase {
            name: format!("{}_cols{}", mode.name(), cols),
            cols,
            retained,
            peak,
            allocs,
            alloc_bytes,
            after_drop,
            rss_before_kib: rss0,
            rss_after_kib: rss1,
            hash: hash.0,
        },
        mismatches,
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let div: usize = if small { 4 } else { 1 };
    let plan: [(Mode, usize); 6] = [
        (Mode::Zero, 64 / div),
        (Mode::Zero, 289 / div),
        (Mode::Zero, 1024 / div),
        (Mode::Sparse, 289 / div),
        (Mode::Sparse, 1024 / div),
        (Mode::Dense, 289 / div),
    ];
    let mut phases = Vec::new();
    let mut mismatches = 0usize;
    let mut overall = Hasher(0x8422_2325_cbf2_9ce4);
    for (mode, cols) in plan {
        let (phase, bad) = run_phase(mode, cols.max(1));
        overall.feed(phase.hash);
        mismatches += bad;
        phases.push(phase);
    }
    if json {
        let rows: Vec<String> = phases
            .iter()
            .map(|p| {
                format!(
                    "{{\"phase\":\"{}\",\"cols\":{},\"retained_bytes\":{},\"retained_per_column\":{:.1},\"peak_bytes\":{},\"allocs\":{},\"alloc_bytes\":{},\"live_after_index_drop\":{},\"rss_before_kib\":{},\"rss_after_kib\":{},\"hash\":\"{:#x}\"}}",
                    p.name,
                    p.cols,
                    p.retained,
                    p.retained as f64 / p.cols as f64,
                    p.peak,
                    p.allocs,
                    p.alloc_bytes,
                    p.after_drop,
                    p.rss_before_kib,
                    p.rss_after_kib,
                    p.hash
                )
            })
            .collect();
        println!(
            "{{\"small\":{},\"hash\":\"{:#x}\",\"mismatches\":{},\"phases\":[{}]}}",
            small,
            overall.0,
            mismatches,
            rows.join(",")
        );
    } else {
        println!(
            "| phase | cols | retained B | B/col | peak B | allocs | alloc B | after drop | hash |"
        );
        println!("|---|---:|---:|---:|---:|---:|---:|---:|---|");
        for p in &phases {
            println!(
                "| {} | {} | {} | {:.1} | {} | {} | {} | {} | {:#x} |",
                p.name,
                p.cols,
                p.retained,
                p.retained as f64 / p.cols as f64,
                p.peak,
                p.allocs,
                p.alloc_bytes,
                p.after_drop,
                p.hash
            );
        }
        println!("overall hash {:#x}, mismatches {}", overall.0, mismatches);
    }
    if mismatches > 0 {
        eprintln!("MISMATCH: {mismatches} query results differ from placed blocks");
        std::process::exit(2);
    }
}
