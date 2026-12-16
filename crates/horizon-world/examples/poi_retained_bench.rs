//! Deterministic retained-heap bench for `PoiSnapshot` (#24426): live allocator bytes held by
//! a snapshot built from synthetic custom types at several scales, using registry-shared
//! `BlockProperties` matching the real `villager_professions` caller. Query behaviour is
//! spot-checked against the same states the snapshot was built from.
use horizon_world::block_state_properties::{BlockProperties, SharedStrings};
use horizon_world::chunk::BlockState;
use horizon_world::poi::{PoiIdentity, PoiSnapshot};
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Instant;

struct Counting;
static ON: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicI64 = AtomicI64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ON.load(Ordering::Relaxed) {
            LIVE.fetch_add(layout.size() as i64, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ON.load(Ordering::Relaxed) {
            LIVE.fetch_add(-(layout.size() as i64), Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn live() -> i64 {
    LIVE.load(Ordering::Relaxed)
}

const FACINGS: [&str; 4] = ["north", "south", "east", "west"];
const LEVELS: [&str; 16] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
];

struct SharedFixtureStrings {
    facing_key: &'static String,
    level_key: &'static String,
    facings: [&'static String; 4],
    levels: [&'static String; 16],
}

impl SharedFixtureStrings {
    fn new() -> Self {
        let mut strings = SharedStrings::default();
        Self {
            facing_key: strings.get("facing"),
            level_key: strings.get("level"),
            facings: FACINGS.map(|v| strings.get(v)),
            levels: LEVELS.map(|v| strings.get(v)),
        }
    }
}

/// `states_total` distinct custom states over `types` POI types, each state a modded block
/// name with two registry-shared properties (matching `villager_professions`). Deterministic.
fn fixture(
    types: usize,
    states_total: usize,
    shared: &SharedFixtureStrings,
) -> Vec<(String, Vec<BlockState>)> {
    let mut out = Vec::with_capacity(types);
    for t in 0..types {
        let count = states_total / types + usize::from(t < states_total % types);
        let mut states = Vec::with_capacity(count);
        // Iterate in reverse so `prepare()` exercises non-sorted input order.
        for s in (0..count).rev() {
            let facing = shared.facings[s % FACINGS.len()];
            let level = shared.levels[(s / FACINGS.len()) % LEVELS.len()];
            let variant = s / (FACINGS.len() * LEVELS.len());
            states.push(BlockState {
                name: format!("some_mod:block_{t}_{variant}"),
                properties: BlockProperties::from_shared(vec![
                    (shared.facing_key, facing),
                    (shared.level_key, level),
                ]),
            });
        }
        out.push((format!("some_mod:poi_{t}"), states));
    }
    out
}

fn main() {
    // Pre-intern property strings before counting, just as the block registry does at startup.
    let shared = SharedFixtureStrings::new();
    for (types, states) in [(10usize, 1_000usize), (50, 10_000), (100, 50_000)] {
        // Verify outside the counted region that every generated state is distinct.
        let check = fixture(types, states, &shared);
        let distinct: BTreeSet<&BlockState> = check.iter().flat_map(|(_, ss)| ss.iter()).collect();
        assert_eq!(
            distinct.len(),
            states,
            "fixture must generate {states} distinct states (got {})",
            distinct.len()
        );
        drop(distinct);
        drop(check);

        ON.store(true, Ordering::Relaxed);
        let base = live();
        let input = fixture(types, states, &shared);
        let start = Instant::now();
        let snapshot = PoiSnapshot::prepare(input).expect("fixture prepares");
        let build_ms = start.elapsed().as_secs_f64() * 1000.0;
        let retained = live() - base;
        // The first fixture state, rebuilt to probe the snapshot (after measuring).
        let probe = BlockState {
            name: "some_mod:block_0_0".to_string(),
            properties: BlockProperties::from_shared(vec![
                (shared.facing_key, shared.facings[0]),
                (shared.level_key, shared.levels[0]),
            ]),
        };
        let found = snapshot.custom(&probe);
        assert!(found.is_some(), "fixture state resolves");
        drop(probe);
        drop(snapshot);
        let after_drop = live() - base;
        ON.store(false, Ordering::Relaxed);
        println!(
            "types={types} states={states} retained_bytes={retained} per_state={:.1} build_ms={build_ms:.2} probe={found:?}",
            retained as f64 / states as f64
        );
        assert!(
            after_drop <= 4096,
            "snapshot drop releases everything it retained (left {after_drop} B)"
        );
    }
    let _ = PoiIdentity::Custom(0);
}
