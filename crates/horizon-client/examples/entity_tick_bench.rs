//! Deterministic bench for the dropped-item merge pass of the client entity
//! tick: the per-tick `ItemCells` rebuild plus
//! `ItemEntity.mergeWithNeighbours` (`entities::merge_with_neighbours`) over
//! every item, as `tick_dropped_items` runs it. No window, world or resources:
//! a fixed-seed clustered item set, and a `max_stack` closure with the same
//! shape as the game's `item_merge_limit` (a registry lookup by item name).
//!
//! cargo run --profile fast -p horizon-client-lib --example entity_tick_bench -- [--small] [--json] [--reps N] [--items N]
//!
//! The final-state hash is identical across reps and runs (the merge pass is
//! a pure function of the fixture); `--json` prints it for the base/branch
//! byte-identical check.
extern crate horizon_client_lib as horizon_client;
use horizon_client::{
    entities::{ItemCells, ItemEntity, merge_with_neighbours},
    fast_hash::FxHashMap,
    items::ItemStack,
};
use horizon_core::{
    geometry::Vec3,
    random::{EntityRandom, LegacyRandom},
};
use std::{hint::black_box, time::Instant};

const KINDS: [&str; 8] = [
    "minecraft:cobblestone",
    "minecraft:sand",
    "minecraft:gravel",
    "minecraft:dirt",
    "minecraft:stone",
    "minecraft:oak_planks",
    "minecraft:sugar_cane",
    "minecraft:flint",
];

fn make_item(id: u32, kind: &str, count: u32, at: Vec3, age: i32, pickup_delay: i64) -> ItemEntity {
    ItemEntity {
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        random: EntityRandom::own(LegacyRandom::new(0)),
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        id,
        thrower: None,
        target: None,
        stack: ItemStack::new(kind, count),
        health: 5,
        destroyed: false,
        fire_ticks: 0,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        on_ground: true,
        support: Default::default(),
        vertical_collision: false,
        horizontal_collision: false,
        age,
        pickup_delay,
        bob_offset: 0.0,
        ticks: age.max(0) as u32,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
        size_answer: None,
        last_move: None,
    }
}

/// Fixed-seed clustered drops (the shape of the `item_merge` unit tests):
/// items packed into an 8x2x8 block neighbourhood so most merge queries meet
/// neighbours of mixed kinds and counts.
fn clustered(n: usize) -> Vec<ItemEntity> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next_u32 = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as u32
    };
    (0..n)
        .map(|i| {
            let cx = (next_u32() % 8) as i32 - 4;
            let cy = 64 + (next_u32() % 2) as i32;
            let cz = (next_u32() % 8) as i32 - 4;
            let fx = f64::from(next_u32() % 1000) / 1000.0;
            let fy = f64::from(next_u32() % 1000) / 1000.0;
            let fz = f64::from(next_u32() % 1000) / 1000.0;
            let kind = KINDS[(next_u32() as usize) % KINDS.len()];
            let count = 1 + (next_u32() % 12);
            let age = 1 + (next_u32() % 500) as i32;
            let delay = i64::from(next_u32() % 20);
            make_item(
                i as u32 + 1,
                kind,
                count,
                Vec3::new(f64::from(cx) + fx, f64::from(cy) + fy, f64::from(cz) + fz),
                age,
                delay,
            )
        })
        .collect()
}

fn hash_state(items: &[ItemEntity], removed: &[bool]) -> u64 {
    // FNV-1a over the fields the merge pass mutates (and the position it must
    // not); identical input fixture => identical hash, every rep.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for (item, gone) in items.iter().zip(removed) {
        mix(u64::from(item.id));
        mix(u64::from(item.stack.count));
        mix(item.age as u32 as u64);
        mix(item.pickup_delay as u64);
        mix(u64::from(*gone));
        mix(item.position.x.to_bits());
        mix(item.position.y.to_bits());
        mix(item.position.z.to_bits());
    }
    h
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let flag = |name: &str, default: usize| {
        args.windows(2)
            .find(|w| w[0] == name)
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(default)
    };
    let n = flag("--items", if small { 200 } else { 600 }).max(1);
    let reps = flag("--reps", if small { 2 } else { 7 }).max(1);

    // The registry-limit lookup the game passes as `item_merge_limit`'s inner
    // half (`ItemStack.getMaxStackSize`): a hash lookup by item name.
    let mut limits: FxHashMap<String, u32> = FxHashMap::default();
    for kind in KINDS {
        limits.insert(kind.to_string(), 64);
    }
    let max_stack = |stack: &ItemStack| limits.get(&*stack.item).copied().unwrap_or(64);

    let template = clustered(n);
    let mut cells = ItemCells::default();
    let run_pass = |items: &mut Vec<ItemEntity>, cells: &mut ItemCells| -> u64 {
        let mut removed = vec![false; items.len()];
        cells.reset(items);
        for i in 0..items.len() {
            merge_with_neighbours(items, &mut removed, cells, i, true, &max_stack);
        }
        hash_state(items, &removed)
    };

    // Warm-up (sizes the cells' backing buffers), then timed reps from the
    // pristine template clone; the clone stays outside the timed window.
    let mut items = template.clone();
    let expected = run_pass(&mut items, &mut cells);
    let mut rep_us: Vec<f64> = Vec::with_capacity(reps);
    for _ in 0..reps {
        let mut items = template.clone();
        let start = Instant::now();
        let hash = run_pass(&mut items, &mut cells);
        let us = start.elapsed().as_secs_f64() * 1e6;
        assert_eq!(hash, expected, "merge pass must be deterministic");
        rep_us.push(black_box(us));
    }
    rep_us.sort_by(f64::total_cmp);
    let median = rep_us[rep_us.len() / 2];
    if json {
        let reps_csv = rep_us
            .iter()
            .map(|us| format!("{us:.3}"))
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "{{\"bench\":\"entity_tick\",\"items\":{n},\"reps\":{reps},\"small\":{small},\"hash\":\"{expected:016x}\",\"median_us\":{median:.3},\"rep_us\":[{reps_csv}]}}"
        );
    } else {
        println!(
            "entity_tick items={n} reps={reps} small={small} hash={expected:016x} median_us={median:.3} rep_us={rep_us:.3?}"
        );
    }
}
