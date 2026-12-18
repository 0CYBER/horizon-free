//! Retained heap of entity tracking storage (`lan::entity::Entities` and one
//! client's `Tracker`) at several entity counts, through the production
//! `Entities::tick` pass: the game's `EntityState` list in, packet bodies and
//! track events out.
//!
//! Measurement is a counting `GlobalAlloc`: per phase, `peak_live` is the
//! most live heap above the phase baseline (inputs already built) and
//! `live_after` is what the phase still holds once the tick's bodies and
//! events are dropped, which is the retained `Entities`/`Tracker` storage
//! between ticks. Dropping both must return the live heap to the baseline
//! (`live_after_drop`), apart from any process-wide cache the code under
//! test keeps.
//!
//! The output hash (FNV-1a over every packet body and track event, in order)
//! is the behaviour oracle: base and branch must agree. Once a base run
//! establishes it, `EXPECTED_HASH` is filled in and a mismatch exits nonzero.
//!
//! Usage: memory_entity_bench [--small] [--json]

extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    fast_hash::FxHashSet,
    lan::{
        Body,
        entity::{Entities, EntityState, Riding, Tracker, Viewer},
    },
};
use horizon_protocol::entity_data::{Value, serializer};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator, counting sizes and calls only.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Relaxed);
            let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new) };
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            if new >= layout.size() {
                let d = new - layout.size();
                ALLOC_BYTES.fetch_add(d, Relaxed);
                let now = LIVE.fetch_add(d, Relaxed) + d;
                PEAK.fetch_max(now, Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new, Relaxed);
            }
        }
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The hash a base run established (full-size phases); a run whose output
/// differs exits nonzero.
const EXPECTED_HASH: &str = "354b9e81c8b417ce";

fn live() -> usize {
    LIVE.load(Relaxed)
}

fn reset_peak_and_counters() {
    PEAK.store(live(), Relaxed);
    ALLOCS.store(0, Relaxed);
    ALLOC_BYTES.store(0, Relaxed);
}

/// Fixed-seed LCG: the input must be identical on both sides and every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const KINDS: [&str; 4] = [
    "minecraft:zombie",
    "minecraft:item",
    "minecraft:sheep",
    "minecraft:arrow",
];

fn kind_id(kind: &str) -> Option<i32> {
    Some(match kind {
        "minecraft:zombie" => 54,
        "minecraft:item" => 160,
        "minecraft:sheep" => 170,
        _ => 2,
    })
}

fn build_states(n: usize) -> Vec<EntityState> {
    let mut rng = Rng(0x853c_49e6_748f_ea9b);
    (0..n)
        .map(|i| {
            let chunk_x = (i % 13) as i32 - 6;
            let chunk_z = ((i / 13) % 13) as i32 - 6;
            let mut e = EntityState::default();
            e.id = i as i32 + 1;
            e.uuid = 0x1000 + i as u128;
            e.kind = KINDS[i % KINDS.len()].to_string();
            e.position = [
                f64::from(chunk_x * 16 + (rng.next() % 16) as i32),
                64.0,
                f64::from(chunk_z * 16 + (rng.next() % 16) as i32),
            ];
            e.yaw = (rng.next() % 360) as f32;
            e.head_yaw = e.yaw;
            e.on_ground = true;
            e.velocity = [(rng.next() % 3) as f64 * 0.1, 0.0, 0.0];
            e.idle = i % 5 == 0;
            if i % 7 == 0 {
                e.meta = vec![(0, serializer::BYTE, Value::Byte(1))];
            }
            if i % 11 == 0 {
                e.equipment = vec![(0, None)];
            }
            e
        })
        .collect()
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    const PRIME: u64 = 0x100_0000_01b3;
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(PRIME);
    }
}

fn vm_kb(field: &str) -> usize {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))
                .and_then(|l| l[field.len()..].trim().trim_end_matches(" kB").parse().ok())
        })
        .unwrap_or(0)
}

struct Phase {
    n: usize,
    peak_live: usize,
    live_after: usize,
    live_after_drop: usize,
    allocs: usize,
    alloc_bytes: usize,
    tracked: usize,
    hash: u64,
}

fn run_phase(n: usize, ticks: usize, hash: &mut u64) -> Phase {
    let mut states = build_states(n);
    let chunks: FxHashSet<(i32, i32)> =
        (-6..6).flat_map(|x| (-6..6).map(move |z| (x, z))).collect();
    let mut level = Entities::default();
    let mut tracker = Tracker::default();

    let baseline = live();
    reset_peak_and_counters();

    let mut tracked = 0usize;
    for tick in 0..ticks {
        for (i, e) in states.iter_mut().enumerate() {
            e.position[0] += ((i + tick) % 3) as f64 * 0.25;
        }
        let refs: Vec<&EntityState> = states.iter().collect();
        let mut out: Vec<Body> = Vec::new();
        {
            let mut viewers = [Viewer {
                entity_id: -1_000_000,
                spectator: false,
                permission: 0,
                horizon: true,
                head_sync: false,
                general_entity: false,
                moved: true,
                position: [0.0, 64.0, 0.0],
                view_distance: 8,
                chunks: &chunks,
                sources: None,
                tracker: &mut tracker,
                out: &mut out,
                gone: None,
            }];
            level.tick(&refs, &Riding::default(), &mut viewers, kind_id);
        }
        for body in &out {
            for packet in body.packets() {
                fnv(hash, packet);
                fnv(hash, &[0xff]);
            }
        }
        drop(out);
        for event in tracker.take_events() {
            fnv(hash, &event.entity.to_le_bytes());
            fnv(hash, &[u8::from(event.start)]);
            fnv(hash, &event.tracked.uuid.to_le_bytes());
            fnv(hash, event.tracked.kind.as_bytes());
            fnv(hash, &[0xfe]);
        }
        tracked = tracker.len();
    }
    fnv(hash, &(level.len() as u64).to_le_bytes());
    fnv(hash, &(tracked as u64).to_le_bytes());
    for probe_id in [1i32, 2, 3, n as i32] {
        fnv(hash, &[u8::from(tracker.is_tracking(probe_id))]);
    }

    let peak_live = PEAK.load(Relaxed).saturating_sub(baseline);
    let live_after = live().saturating_sub(baseline);
    let allocs = ALLOCS.load(Relaxed);
    let alloc_bytes = ALLOC_BYTES.load(Relaxed);

    drop(level);
    drop(tracker);
    let live_after_drop = live().saturating_sub(baseline);

    Phase {
        n,
        peak_live,
        live_after,
        live_after_drop,
        allocs,
        alloc_bytes,
        tracked,
        hash: *hash,
    }
}

/// One warm-up tick, so lazy thread pools are not charged to the first phase.
fn warmup(hash: &mut u64) {
    let states = build_states(16);
    let chunks: FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
    let mut level = Entities::default();
    let mut tracker = Tracker::default();
    let refs: Vec<&EntityState> = states.iter().collect();
    let mut out: Vec<Body> = Vec::new();
    {
        let mut viewers = [Viewer {
            entity_id: -1_000_000,
            spectator: false,
            permission: 0,
            horizon: true,
            head_sync: false,
            general_entity: false,
            moved: true,
            position: [0.0, 64.0, 0.0],
            view_distance: 8,
            chunks: &chunks,
            sources: None,
            tracker: &mut tracker,
            out: &mut out,
            gone: None,
        }];
        level.tick(&refs, &Riding::default(), &mut viewers, kind_id);
    }
    for body in &out {
        for packet in body.packets() {
            fnv(hash, packet);
        }
    }
    let _ = tracker.take_events();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let scales: &[usize] = if small {
        &[100, 1_000, 5_000]
    } else {
        &[1_000, 10_000, 50_000]
    };
    let ticks = if small { 2 } else { 3 };

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    // The warm-up feeds the same deterministic stream on both sides; its
    // hash is kept out of the oracle (reset after), only its side effects
    // (pool creation, any process-wide cache) carry over.
    warmup(&mut hash);
    hash = 0xcbf2_9ce4_8422_2325;

    let mut phases = Vec::new();
    for &n in scales {
        phases.push(run_phase(n, ticks, &mut hash));
    }
    let hash_hex = format!("{hash:016x}");

    if json {
        let parts: Vec<String> = phases
            .iter()
            .map(|p| {
                format!(
                    "{{\"n\":{},\"peak_live\":{},\"live_after\":{},\"live_after_drop\":{},\"allocs\":{},\"alloc_bytes\":{},\"tracked\":{},\"hash\":\"{:016x}\"}}",
                    p.n, p.peak_live, p.live_after, p.live_after_drop, p.allocs, p.alloc_bytes, p.tracked, p.hash
                )
            })
            .collect();
        println!(
            "{{\"bench\":\"memory_entity_bench\",\"small\":{},\"hash\":\"{}\",\"vmrss_kb\":{},\"vmhwm_kb\":{},\"phases\":[{}]}}",
            small,
            hash_hex,
            vm_kb("VmRSS:"),
            vm_kb("VmHWM:"),
            parts.join(",")
        );
    } else {
        println!("n      peak_live  live_after  after_drop  allocs     alloc_bytes  tracked");
        for p in &phases {
            println!(
                "{:<7}{:<11}{:<12}{:<12}{:<11}{:<13}{}",
                p.n,
                p.peak_live,
                p.live_after,
                p.live_after_drop,
                p.allocs,
                p.alloc_bytes,
                p.tracked
            );
        }
        println!(
            "hash {hash_hex} vmrss_kb {} vmhwm_kb {}",
            vm_kb("VmRSS:"),
            vm_kb("VmHWM:")
        );
    }

    if !small && !EXPECTED_HASH.is_empty() && EXPECTED_HASH != hash_hex {
        eprintln!("hash mismatch: expected {EXPECTED_HASH}, got {hash_hex}");
        std::process::exit(2);
    }
}
