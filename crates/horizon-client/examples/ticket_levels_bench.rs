//! Retained-memory bench for the server chunk map (`ticket_levels::ChunkTickets`,
//! Horizon's `DistanceManager`/`ChunkTracker`): builds ticket windows at several
//! radii/scales through the production API, snapshots counting-allocator
//! live/peak/alloc deltas while the tickets are retained, and hashes every
//! chunk's ticking predicates plus the sorted random-ticking list (FNV-1a).
//! The hash is the oracle: it must be identical on every codebase that claims
//! identical residency/ticket semantics, and the binary exits non-zero when it
//! differs from the embedded expected hash for the selected scale set.
//!
//! Run: cargo run --release -p horizon-client-lib --example ticket_levels_bench -- [--small] [--json]
extern crate horizon_client_lib as horizon_client;

use horizon_client::ticket_levels::{ChunkTickets, Sources, ViewedTicket};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> usize {
    LIVE.load(Ordering::Relaxed)
}

/// Hashes of the unmodified chunk map, recorded from the base tree: a change
/// that alters residency or ticket semantics changes one of these.
const EXPECTED_SMALL: u64 = 0x644b_f557_c53f_2800;
const EXPECTED_FULL: u64 = 0xe286_77f2_f3e9_42d4;

struct Phase {
    name: String,
    sources: Sources,
    bbox: (i32, i32, i32, i32),
    portals: Vec<(i32, i32)>,
    move_to: Option<Sources>,
}

fn viewed(center: (i32, i32), radius: i32, ticking: bool) -> ViewedTicket {
    ViewedTicket {
        center,
        radius,
        ticking,
    }
}

fn player_sources(players: Vec<(i32, i32)>, view: i32, sim: i32) -> Sources {
    Sources {
        players,
        view_distance: view,
        simulation_distance: sim,
        ..Sources::default()
    }
}

fn phases(small: bool) -> Vec<Phase> {
    let mut out = Vec::new();
    let s = small;
    // One nearby player: the smallest grid window.
    out.push(Phase {
        name: "player_close".into(),
        sources: player_sources(vec![(0, 0)], 10, 10),
        bbox: (-20, -20, 20, 20),
        portals: Vec::new(),
        move_to: None,
    });
    // Players spread far apart: the tiled map.
    let spread: Vec<(i32, i32)> = (0..if s { 8 } else { 32 })
        .map(|i| ((i % 8) * 160 - 400, (i / 8) * 160 - 300))
        .collect();
    out.push(Phase {
        name: "players_spread".into(),
        sources: player_sources(spread, 10, 10),
        bbox: (-430, -330, 760, 650),
        portals: Vec::new(),
        move_to: None,
    });
    // Ticking viewed areas at several radii: one ticket source per chunk of
    // the square, at three scales.
    for (name, radius) in [
        ("viewed_ticking_small", if s { 3 } else { 4 }),
        ("viewed_ticking_mid", if s { 7 } else { 12 }),
        ("viewed_ticking_large", if s { 11 } else { 24 }),
    ] {
        let c = (radius * 40, -radius * 17);
        out.push(Phase {
            name: name.into(),
            sources: Sources {
                viewed: vec![viewed(c, radius, true)],
                view_distance: 10,
                simulation_distance: 10,
                ..Sources::default()
            },
            bbox: (
                c.0 - radius - 6,
                c.1 - radius - 6,
                c.0 + radius + 6,
                c.1 + radius + 6,
            ),
            portals: Vec::new(),
            move_to: None,
        });
    }
    // Twelve overlapping ticking viewed areas: twelve sources on the inner
    // chunks, past any small inline packing.
    let radius = if s { 3 } else { 6 };
    out.push(Phase {
        name: "viewed_ticking_overlap".into(),
        sources: Sources {
            viewed: (0..12).map(|_| viewed((33, -44), radius, true)).collect(),
            view_distance: 10,
            simulation_distance: 10,
            ..Sources::default()
        },
        bbox: (
            33 - radius - 6,
            -44 - radius - 6,
            33 + radius + 6,
            -44 + radius + 6,
        ),
        portals: Vec::new(),
        move_to: None,
    });
    // A ticking viewed area that moves: sources are removed and re-added on
    // the advance path, not only built from nothing.
    let radius = if s { 6 } else { 12 };
    out.push(Phase {
        name: "viewed_ticking_move".into(),
        sources: Sources {
            viewed: vec![viewed((0, 0), radius, true)],
            view_distance: 10,
            simulation_distance: 10,
            ..Sources::default()
        },
        bbox: (-radius - 8, -radius - 6, radius + 20, radius + 6),
        portals: Vec::new(),
        move_to: Some(Sources {
            viewed: vec![viewed((radius, 0), radius, true)],
            view_distance: 10,
            simulation_distance: 10,
            ..Sources::default()
        }),
    });
    // Twelve overlapping ticking viewed areas shrinking to five: sources are
    // removed from lists too long to pack inline, and five stay behind.
    out.push(Phase {
        name: "viewed_ticking_overlap_shrink".into(),
        sources: Sources {
            viewed: (0..12).map(|_| viewed((-70, 60), radius, true)).collect(),
            view_distance: 10,
            simulation_distance: 10,
            ..Sources::default()
        },
        bbox: (
            -70 - radius - 6,
            60 - radius - 6,
            -70 + radius + 6,
            60 + radius + 6,
        ),
        portals: Vec::new(),
        move_to: Some(Sources {
            viewed: (0..5).map(|_| viewed((-70, 60), radius, true)).collect(),
            view_distance: 10,
            simulation_distance: 10,
            ..Sources::default()
        }),
    });
    // Players, forced chunks and portal tickets together.
    let forced: Vec<(i32, i32)> = (0..if s { 40 } else { 160 })
        .map(|i| (i - 80, 90))
        .collect();
    let portals: Vec<(i32, i32)> = (0..if s { 40 } else { 160 })
        .map(|i| (200 - i, -120 + (i % 7)))
        .collect();
    out.push(Phase {
        name: "mixed".into(),
        sources: Sources {
            players: vec![(0, 0), (120, 40), (-120, -40)],
            forced,
            view_distance: 10,
            simulation_distance: 6,
            ..Sources::default()
        },
        bbox: (-160, -160, 260, 130),
        portals,
        move_to: None,
    });
    out
}

fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn hash_tickets(tickets: &ChunkTickets, bbox: (i32, i32, i32, i32)) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let levels = tickets.levels();
    let (x0, z0, x1, z1) = bbox;
    for z in z0..=z1 {
        for x in x0..=x1 {
            let mut bits = 0u8;
            bits |= u8::from(levels.entity_ticking(x, z));
            bits |= u8::from(levels.block_ticking(x, z)) << 1;
            bits |= u8::from(levels.random_ticking(x, z)) << 2;
            bits |= u8::from(levels.loaded_ticking(x, z)) << 3;
            bits |= u8::from(levels.loaded_entity_ticking(x, z)) << 4;
            bits |= u8::from(levels.in_entity_ticking_range(x, z)) << 5;
            hash = fnv(hash, &[bits, tickets.loading_level(x, z)]);
        }
    }
    let mut ticking = Vec::new();
    let listed = levels.random_ticking_sorted(&mut ticking);
    hash = fnv(hash, &[u8::from(listed)]);
    for (x, z) in &ticking {
        hash = fnv(hash, &x.to_le_bytes());
        hash = fnv(hash, &z.to_le_bytes());
    }
    hash
}

struct Stats {
    live_delta: usize,
    peak_delta: usize,
    alloc_calls: usize,
    alloc_bytes: usize,
}

fn run_phase(phase: &Phase) -> (Stats, u64) {
    let base = live();
    PEAK.store(base, Ordering::Relaxed);
    ALLOC_CALLS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    let mut tickets = ChunkTickets::default();
    for &p in &phase.portals {
        tickets.add_portal(p);
    }
    tickets.update(Some(phase.sources.clone()));
    if let Some(moved) = &phase.move_to {
        tickets.update(Some(moved.clone()));
    }
    let _ = tickets.take_changes();
    // Snapshot while exactly the tickets (and their stored sources) are retained.
    let stats = Stats {
        live_delta: live().saturating_sub(base),
        peak_delta: PEAK.load(Ordering::Relaxed).saturating_sub(base),
        alloc_calls: ALLOC_CALLS.load(Ordering::Relaxed),
        alloc_bytes: ALLOC_BYTES.load(Ordering::Relaxed),
    };
    let hash = hash_tickets(&tickets, phase.bbox);
    (stats, hash)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    // Warm lazy statics and allocator arenas outside every measured phase.
    let warm = Phase {
        name: "warmup".into(),
        sources: player_sources(vec![(0, 0)], 4, 4),
        bbox: (-8, -8, 8, 8),
        portals: Vec::new(),
        move_to: None,
    };
    std::hint::black_box(run_phase(&warm).1);

    let mut combined = 0xcbf2_9ce4_8422_2325u64;
    let mut total_live = 0usize;
    let mut rows = Vec::new();
    for phase in phases(small) {
        let (stats, hash) = run_phase(&phase);
        combined = fnv(combined, &hash.to_le_bytes());
        total_live += stats.live_delta;
        if json {
            rows.push(format!(
                "{{\"name\":\"{}\",\"live_delta\":{},\"peak_delta\":{},\"alloc_calls\":{},\"alloc_bytes\":{},\"hash\":\"{:016x}\"}}",
                phase.name, stats.live_delta, stats.peak_delta, stats.alloc_calls, stats.alloc_bytes, hash
            ));
        } else {
            println!(
                "{} live_delta={} peak_delta={} alloc_calls={} alloc_bytes={} hash={hash:016x}",
                phase.name,
                stats.live_delta,
                stats.peak_delta,
                stats.alloc_calls,
                stats.alloc_bytes
            );
        }
    }
    if json {
        println!(
            "{{\"small\":{small},\"total_live_delta\":{total_live},\"hash\":\"{combined:016x}\",\"phases\":[{}]}}",
            rows.join(",")
        );
    } else {
        println!("total_live_delta={total_live} hash={combined:016x}");
    }
    let expected = if small { EXPECTED_SMALL } else { EXPECTED_FULL };
    if expected != 0 && expected != combined {
        eprintln!("hash mismatch: got {combined:016x}, expected {expected:016x}");
        std::process::exit(1);
    }
}
