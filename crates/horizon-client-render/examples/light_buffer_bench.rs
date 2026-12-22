//! Deterministic retained-memory bench for light buffers (W2-06).
//!
//! Builds `LightTables` plus lit chunk grids at several scales with no game
//! data (synthetic block facts), retains the tables and the `Light` sections
//! `light_chunk` returns (the pooled lighting scratch stays retained in the
//! library's pool), and reports counting-allocator allocs/bytes, peak live
//! and live-after per phase plus an FNV-1a hash of every retained light
//! value. Base and branch must print the identical hash; with
//! `--expect-hash <hex>` the bench exits nonzero on a mismatch.
//!
//!     cargo run --release -p horizon-client-render --example light_buffer_bench
//!     cargo run --release -p horizon-client-render --example light_buffer_bench -- --small --json
use horizon_client_render::{
    blocks::{BlockFacts, Fluid, RenderShape, Sounds, StateFacts},
    chunk::{Chunk, ColumnLayout, Light},
    light::{LightTables, light_chunk},
};
use horizon_world::registry::BlockStateId;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::HashMap,
    hint::black_box,
    sync::atomic::{AtomicI64, AtomicU64, Ordering},
    time::Instant,
};

// --- counting allocator -------------------------------------------------
static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK_LIVE: AtomicU64 = AtomicU64::new(0);

struct Counting;
fn on_alloc(size: usize) {
    ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    ALLOC_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    let live = LIVE.fetch_add(size as i64, Ordering::Relaxed) + size as i64;
    if live > 0 {
        PEAK_LIVE.fetch_max(live as u64, Ordering::Relaxed);
    }
}
fn on_free(size: usize) {
    LIVE.fetch_sub(size as i64, Ordering::Relaxed);
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            on_alloc(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            on_alloc(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        on_free(layout.size());
        unsafe { System.dealloc(ptr, layout) };
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            on_free(layout.size());
            on_alloc(new_size);
        }
        p
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

#[derive(Clone, Copy)]
struct Snap {
    allocs: u64,
    bytes: u64,
    live: i64,
}
fn snap() -> Snap {
    Snap {
        allocs: ALLOC_COUNT.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        live: LIVE.load(Ordering::Relaxed),
    }
}
fn reset_peak() {
    let live = LIVE.load(Ordering::Relaxed).max(0) as u64;
    PEAK_LIVE.store(live, Ordering::Relaxed);
}
fn vm(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
        })
        .map(|kb| kb * 1024)
        .unwrap_or(0)
}

// --- synthetic facts -----------------------------------------------------
fn state_facts(
    emission: u8,
    dampening: u8,
    shared: &(
        std::sync::Arc<str>,
        Sounds,
        std::sync::Arc<[std::sync::Arc<str>]>,
        std::sync::Arc<[[f64; 6]]>,
    ),
) -> StateFacts {
    StateFacts {
        name: shared.0.clone(),
        emission,
        dynamic_light: false,
        dampening,
        skylight_down: false,
        shape_occlusion: false,
        can_occlude: false,
        solid_render: false,
        hardness: 0.0,
        requires_tool: false,
        replaceable: false,
        random_ticks: false,
        block_entity: false,
        render_shape: RenderShape::Model,
        destroy_overlay: false,
        full_collision: false,
        friction: 0.0,
        explosion_resistance: 0.0,
        item: shared.0.clone(),
        pick_item: shared.0.clone(),
        sounds: shared.1.clone(),
        fluid: Fluid::None,
        fluid_level: 0,
        fluid_falling: false,
        waterlogged: false,
        random_offset: false,
        outline_offset: false,
        spawn_terrain_particles: true,
        legacy_solid: false,
        sturdy_full: 0,
        classes: shared.2.clone(),
        outline: shared.3.clone(),
        outline_edges: shared.3.clone(),
        map_color: 0,
    }
}

fn build_facts(n_states: usize) -> BlockFacts {
    let empty_s: std::sync::Arc<str> = std::sync::Arc::from("");
    let sounds = Sounds {
        volume: 0.0,
        pitch: 0.0,
        break_sound: empty_s.clone(),
        step: empty_s.clone(),
        place: empty_s.clone(),
        hit: empty_s.clone(),
        fall: empty_s.clone(),
    };
    let shared = (
        empty_s,
        sounds,
        std::sync::Arc::from([]),
        std::sync::Arc::from([]),
    );
    // 0 air, 1 stone, 2 torch, 3 glass, 4 leaves; the rest are filler states
    // that only inflate the retained light tables.
    let mut states = Vec::with_capacity(n_states);
    for i in 0..n_states {
        let (emission, dampening) = match i {
            0 => (0, 0),
            1 => (0, 15),
            2 => (14, 1),
            3 => (0, 0),
            4 => (0, 2),
            _ => (0, (i % 16) as u8),
        };
        states.push(state_facts(emission, dampening, &shared));
    }
    BlockFacts {
        states: states.into(),
        air: BlockStateId(0),
        woods: HashMap::new(),
        sign_texts: HashMap::new(),
        experience: HashMap::new(),
        contacts: Default::default(),
    }
}

fn build_region(seed: u64) -> Vec<Chunk> {
    let mut rng = seed;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };
    let layout = ColumnLayout::VANILLA;
    let mut chunks = Vec::with_capacity(9);
    for cz in -1..=1 {
        for cx in -1..=1 {
            let mut c = Chunk::with_layout(cx, cz, layout);
            for y in layout.min_y()..48 {
                for i in 0..256 {
                    let r = next() % 100;
                    let v = match r {
                        0..=2 => 2,  // torch
                        3..=8 => 3,  // glass
                        9..=14 => 4, // leaves
                        _ => 1,      // stone
                    };
                    c.set(i & 15, y, i >> 4, v);
                }
            }
            c.set(8, 48, 8, 2);
            chunks.push(c);
        }
    }
    chunks
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let expect: Option<u64> = args
        .iter()
        .position(|a| a == "--expect-hash")
        .and_then(|i| {
            args.get(i + 1)
                .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        });
    // Filled in from the base measurement; base and branch must agree.
    const EXPECTED: u64 = 0x32bf_5854_5c16_31b3;
    const EXPECTED_SMALL: u64 = 0x51a7_e998_1107_85dc;

    let scales: &[(usize, usize)] = if small {
        &[(600, 1), (6000, 2)]
    } else {
        &[(600, 1), (6000, 4), (60000, 8)]
    };

    let mut combined: u64 = 0xcbf2_9ce4_8422_2325;
    for &(n_states, grids) in scales {
        let start = snap();
        reset_peak();
        let t0 = Instant::now();

        let facts = build_facts(n_states);
        let tables = LightTables::new(&facts);
        drop(facts);

        // Retained set: the lit sections of every grid.
        let mut retained: Vec<Vec<Light>> = Vec::with_capacity(grids);
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut heap: usize = 0;
        for g in 0..grids {
            let chunks =
                build_region(0x2545_f491_u32 as u64 ^ (g as u64).wrapping_mul(0x9e37_79b9));
            let region = [
                [Some(&chunks[0]), Some(&chunks[1]), Some(&chunks[2])],
                [Some(&chunks[3]), Some(&chunks[4]), Some(&chunks[5])],
                [Some(&chunks[6]), Some(&chunks[7]), Some(&chunks[8])],
            ];
            let lit = light_chunk(&region, &tables, true);
            for l in &lit {
                heap += l.heap_bytes();
                for i in 0..4096 {
                    fnv(&mut hash, &[l.get(i)]);
                }
            }
            retained.push(lit);
        }
        black_box(&retained);

        let end = snap();
        let phase = Snap {
            allocs: end.allocs.wrapping_sub(start.allocs),
            bytes: end.bytes.wrapping_sub(start.bytes),
            live: end.live,
        };
        let peak = PEAK_LIVE.load(Ordering::Relaxed);
        let elapsed_us = t0.elapsed().as_micros() as u64;
        fnv(&mut combined, &hash.to_le_bytes());
        if json {
            println!(
                "{{\"states\":{},\"grids\":{},\"allocs\":{},\"alloc_bytes\":{},\"peak_live\":{},\"live_after\":{},\"light_heap_bytes\":{},\"elapsed_us\":{},\"hash\":\"{:016x}\",\"vm_rss\":{},\"vm_hwm\":{}}}",
                n_states,
                grids,
                phase.allocs,
                phase.bytes,
                peak,
                end.live,
                heap,
                elapsed_us,
                hash,
                vm("VmRSS:"),
                vm("VmHWM:")
            );
        } else {
            println!(
                "states={} grids={} allocs={} alloc_bytes={} peak_live={} live_after={} light_heap={} elapsed_us={} hash={:016x} vm_rss={} vm_hwm={}",
                n_states,
                grids,
                phase.allocs,
                phase.bytes,
                peak,
                end.live,
                heap,
                elapsed_us,
                hash,
                vm("VmRSS:"),
                vm("VmHWM:")
            );
        }
        drop(retained);
        drop(tables);
    }
    if json {
        println!("{{\"combined_hash\":\"{combined:016x}\"}}");
    } else {
        println!("combined_hash={combined:016x}");
    }
    let wanted = expect.unwrap_or(if small { EXPECTED_SMALL } else { EXPECTED });
    if wanted != 0 && wanted != combined {
        eprintln!("hash mismatch: got {combined:016x} want {wanted:016x}");
        std::process::exit(1);
    }
}
