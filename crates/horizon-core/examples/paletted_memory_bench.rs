//! Deterministic retained-memory bench for `PalettedContainer` (horizon-core).
//! A counting `GlobalAlloc` records alloc calls/bytes, peak live bytes and
//! live-after bytes per phase over a retained set of containers, alongside the
//! production `heap_bytes()` capacity sum. Values are formula-generated (fixed
//! seed by construction); the FNV hash over wire form and first-container
//! values is the oracle: exit nonzero if it differs from `EXPECTED` (filled
//! from the base-tree measurement, so base and branch must agree byte-for-byte
//! in palette, bits and words).
//! Usage: paletted_memory_bench [--json] [--small] [--scale N]
use horizon_core::paletted::{PalettedContainer, Strategy};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

#[derive(Default)]
struct Counting;
static ALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static REALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

fn note_live(size: usize) {
    let live = LIVE.fetch_add(size as i64, Ordering::Relaxed) + size as i64;
    PEAK.fetch_max(live, Ordering::Relaxed);
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        note_live(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        note_live(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        REALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        note_live(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

#[derive(Clone, Copy)]
struct Snap {
    calls: u64,
    reallocs: u64,
    bytes: u64,
    live: i64,
    peak: i64,
}
fn snap() -> Snap {
    Snap {
        calls: ALLOC_CALLS.load(Ordering::Relaxed),
        reallocs: REALLOC_CALLS.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        live: LIVE.load(Ordering::Relaxed),
        peak: PEAK.load(Ordering::Relaxed),
    }
}

const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
fn fnv(h: u64, b: u8) -> u64 {
    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
}
fn hash_container(h: u64, c: &PalettedContainer) -> u64 {
    // Wire form: bits, palette (via to_wire), words. Plus sampled values so a
    // semantically different container with the same storage cannot pass.
    let (bits, palette, words) = c.to_wire();
    let mut h = fnv(h, bits);
    for p in &palette {
        for b in p.to_le_bytes() {
            h = fnv(h, b);
        }
    }
    for &w in words.iter() {
        for b in w.to_le_bytes() {
            h = fnv(h, b);
        }
    }
    h
}
fn values_hash(c: &PalettedContainer) -> u64 {
    let mut h = BASIS;
    for i in 0..c.strategy().entries() {
        for b in c.get(i).to_le_bytes() {
            h = fnv(h, b);
        }
    }
    h
}

const BLOCKS: Strategy = Strategy::blocks(15);
const BIOMES: Strategy = Strategy::biomes(7);

/// `distinct` values from 1000, spread by a fixed stride over `entries` cells.
fn template(distinct: u32, entries: usize) -> Vec<u32> {
    (0..entries)
        .map(|i| 1000 + ((i as u32 * 37) % distinct))
        .collect()
}
fn set_built(strategy: Strategy, distinct: u32) -> PalettedContainer {
    let mut c = PalettedContainer::new(strategy, 7);
    let entries = strategy.entries();
    for i in 0..entries {
        let v = if strategy.entries() == 64 {
            10 + ((i as u32 * 37) % distinct)
        } else {
            1000 + ((i as u32 * 37) % distinct)
        };
        c.set(i, v);
    }
    c
}

struct PhaseOut {
    name: &'static str,
    distinct: u32,
    alloc_calls: u64,
    realloc_calls: u64,
    alloc_bytes: u64,
    peak_live_delta: i64,
    live_after_delta: i64,
    heap_bytes_sum: u64,
    hash: u64,
    values_hash: u64,
}

/// Runs `build` for `scale` retained containers inside the counting window.
/// `retained` is pre-sized before the baseline snapshot so its own buffer is
/// not charged to the phase.
fn run_phase(
    name: &'static str,
    distinct: u32,
    scale: usize,
    retained: &mut Vec<PalettedContainer>,
    build: impl Fn() -> PalettedContainer,
) -> PhaseOut {
    retained.clear();
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    let before = snap();
    for _ in 0..scale {
        retained.push(build());
    }
    let after = snap();
    let heap: u64 = retained.iter().map(|c| c.heap_bytes() as u64).sum();
    let mut h = BASIS;
    for c in retained.iter() {
        h = hash_container(h, c);
    }
    let vh = retained.first().map_or(BASIS, values_hash);
    PhaseOut {
        name,
        distinct,
        alloc_calls: after.calls - before.calls,
        realloc_calls: after.reallocs - before.reallocs,
        alloc_bytes: after.bytes - before.bytes,
        peak_live_delta: after.peak - before.live,
        live_after_delta: after.live - before.live,
        heap_bytes_sum: heap,
        hash: h,
        values_hash: vh,
    }
}

/// Hashes from the base-tree run at scale 256 (hashes cover every retained
/// container, so they are scale-dependent; checked only at that scale).
const EXPECTED: &[(&str, u64, u64)] = &[
    ("set17", 1550209971579036453, 11877785762163736483),
    ("set40", 15784956670098268709, 8976294674877738384),
    ("set200", 14060491441185297957, 9261883972772236289),
    ("set256full", 2733426886932447269, 11998930340818324517),
    ("from_values40", 5914843120056092453, 8976294674877738384),
    ("from_values200", 16057574532641267493, 9261883972772236289),
    (
        "from_values300global",
        8651982066888907301,
        9407818187412529326,
    ),
    (
        "from_wire200exact",
        16057574532641267493,
        9261883972772236289,
    ),
    (
        "from_wire200push",
        16057574532641267493,
        9261883972772236289,
    ),
    ("biome_set5", 13465687432103734053, 12480385492806562614),
    (
        "biome_from_values5",
        2343243663281421861,
        13702078118246191542,
    ),
    ("pack200", 16057574532641267493, 9261883972772236289),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut scale = 256usize;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--small" => scale = 16,
            "--scale" => {
                scale = it
                    .next()
                    .expect("--scale needs N")
                    .parse()
                    .expect("--scale N");
            }
            "--help" | "-h" => {
                println!("Usage: paletted_memory_bench [--json] [--small] [--scale N]");
                return;
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    // Warm the dense-table thread-local and allocator arenas so one-time
    // capacity is in every baseline, base and branch alike.
    {
        let v = template(200, 4096);
        let c = PalettedContainer::from_values(BLOCKS, &v);
        std::hint::black_box(c.pack());
        let _ = set_built(BLOCKS, 200);
        let bv = template(5, 64);
        let _ = PalettedContainer::from_values(BIOMES, &bv);
    }

    let t40 = template(40, 4096);
    let t200 = template(200, 4096);
    let t300 = template(300, 4096);
    let b5 = template(5, 64);
    // Wire templates (bits/palette/words of a from_values container).
    let wire200_container = PalettedContainer::from_values(BLOCKS, &t200);
    let wire200 = wire200_container.to_wire();
    let wire200_words: Vec<u64> = wire200.2.to_vec();
    let wire200_palette: Vec<u32> = wire200.1.clone();

    let mut retained: Vec<PalettedContainer> = Vec::with_capacity(scale);
    let mut phases: Vec<PhaseOut> = Vec::new();
    phases.push(run_phase("set17", 17, scale, &mut retained, || {
        set_built(BLOCKS, 17)
    }));
    phases.push(run_phase("set40", 40, scale, &mut retained, || {
        set_built(BLOCKS, 40)
    }));
    phases.push(run_phase("set200", 200, scale, &mut retained, || {
        set_built(BLOCKS, 200)
    }));
    phases.push(run_phase("set256full", 256, scale, &mut retained, || {
        set_built(BLOCKS, 256)
    }));
    phases.push(run_phase("from_values40", 40, scale, &mut retained, || {
        PalettedContainer::from_values(BLOCKS, &t40)
    }));
    phases.push(run_phase(
        "from_values200",
        200,
        scale,
        &mut retained,
        || PalettedContainer::from_values(BLOCKS, &t200),
    ));
    phases.push(run_phase(
        "from_values300global",
        300,
        scale,
        &mut retained,
        || PalettedContainer::from_values(BLOCKS, &t300),
    ));
    phases.push(run_phase(
        "from_wire200exact",
        200,
        scale,
        &mut retained,
        || {
            PalettedContainer::from_wire(
                BLOCKS,
                wire200.0,
                wire200_palette.clone(),
                wire200_words.clone(),
            )
            .unwrap()
        },
    ));
    phases.push(run_phase(
        "from_wire200push",
        200,
        scale,
        &mut retained,
        || {
            // Caller that push-builds the palette (capacity doubles past len).
            let mut palette: Vec<u32> = Vec::new();
            for &p in &wire200_palette {
                palette.push(p);
            }
            PalettedContainer::from_wire(BLOCKS, wire200.0, palette, wire200_words.clone()).unwrap()
        },
    ));
    phases.push(run_phase("biome_set5", 5, scale, &mut retained, || {
        set_built(BIOMES, 5)
    }));
    phases.push(run_phase(
        "biome_from_values5",
        5,
        scale,
        &mut retained,
        || PalettedContainer::from_values(BIOMES, &b5),
    ));

    // pack() control phase: containers retained outside the window; measure
    // transient pack allocations and hash the Packed form.
    {
        retained.clear();
        for _ in 0..scale {
            retained.push(PalettedContainer::from_values(BLOCKS, &t200));
        }
        PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
        let before = snap();
        let mut h = BASIS;
        for c in retained.iter() {
            let p = c.pack();
            h = fnv(h, p.bits);
            for &v in &p.palette {
                for b in v.to_le_bytes() {
                    h = fnv(h, b);
                }
            }
            if let Some(words) = &p.data {
                for &w in words {
                    for b in w.to_le_bytes() {
                        h = fnv(h, b);
                    }
                }
            }
        }
        let after = snap();
        phases.push(PhaseOut {
            name: "pack200",
            distinct: 200,
            alloc_calls: after.calls - before.calls,
            realloc_calls: after.reallocs - before.reallocs,
            alloc_bytes: after.bytes - before.bytes,
            peak_live_delta: after.peak - before.live,
            live_after_delta: after.live - before.live,
            heap_bytes_sum: retained.iter().map(|c| c.heap_bytes() as u64).sum(),
            hash: h,
            values_hash: retained.first().map_or(BASIS, values_hash),
        });
    }

    let mut mismatch = false;
    for p in &phases {
        if scale != 256 {
            break;
        }
        if let Some((_, eh, ev)) = EXPECTED.iter().find(|(n, _, _)| *n == p.name)
            && (*eh != p.hash || *ev != p.values_hash)
        {
            eprintln!(
                "HASH MISMATCH {}: got {}/{} want {}/{}",
                p.name, p.hash, p.values_hash, eh, ev
            );
            mismatch = true;
        }
    }

    if json {
        let mut s = String::from("{\"scale\":");
        s.push_str(&scale.to_string());
        s.push_str(",\"phases\":[");
        for (i, p) in phases.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"name\":\"{}\",\"distinct\":{},\"alloc_calls\":{},\"realloc_calls\":{},\"alloc_bytes\":{},\"peak_live_delta\":{},\"live_after_delta\":{},\"heap_bytes_sum\":{},\"hash\":{},\"values_hash\":{}}}",
                p.name, p.distinct, p.alloc_calls, p.realloc_calls, p.alloc_bytes,
                p.peak_live_delta, p.live_after_delta, p.heap_bytes_sum, p.hash, p.values_hash
            ));
        }
        s.push_str("]}");
        println!("{s}");
    } else {
        println!("paletted_memory_bench scale={scale}");
        for p in &phases {
            println!(
                "{:22} distinct={:3} allocs={:7} reallocs={:6} alloc_bytes={:9} peak_live_delta={:9} live_after_delta={:9} heap_bytes_sum={:9} hash={} values_hash={}",
                p.name,
                p.distinct,
                p.alloc_calls,
                p.realloc_calls,
                p.alloc_bytes,
                p.peak_live_delta,
                p.live_after_delta,
                p.heap_bytes_sum,
                p.hash,
                p.values_hash
            );
        }
    }
    if mismatch {
        std::process::exit(2);
    }
}
