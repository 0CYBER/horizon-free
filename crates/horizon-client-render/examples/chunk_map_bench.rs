//! Deterministic load/unload/travel sequence over `ChunkMap`: a fixed-seed
//! window of resident chunks travels a square path, loading the leading
//! strip, unloading the trailing strip, probing lookups and `surrounded`
//! neighbour queries along the way. The whole sequence runs twice and the
//! state hash (from membership, lookups and neighbour answers only) must
//! match, so it can be compared across builds at the fixed seed.
//! `cargo run --release -p horizon-client-render --example chunk_map_bench [-- --small] [--json]`
use horizon_client_render::{chunk::Chunk, chunk_map::ChunkMap};
use std::{sync::Arc, time::Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(hash: &mut u64, value: u64) {
    *hash ^= value;
    *hash = hash.wrapping_mul(FNV_PRIME);
}

fn pack(key: (i32, i32)) -> u64 {
    u64::from(key.0 as u32) | (u64::from(key.1 as u32) << 32)
}

struct Outcome {
    hash: u64,
    inserts: u64,
    removes: u64,
    gets: u64,
    surrounded: u64,
}

fn run(small: bool) -> Outcome {
    let radius: i32 = if small { 10 } else { 40 };
    let leg: i32 = if small { 40 } else { 120 };
    // A small pool of shared chunks: the bench measures map bookkeeping,
    // not chunk construction, and every key still gets its own entry. Half
    // the pool is fresh (even indices), so both fresh branches of `insert`
    // run and the fresh set the hash observes is non-empty.
    let pool: Vec<Arc<Chunk>> = (0..32)
        .map(|i| {
            let mut chunk = Chunk::empty(0, 0);
            chunk.fresh = i % 2 == 0;
            Arc::new(chunk)
        })
        .collect();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d ^ u64::from(radius as u32));
    let mut map = ChunkMap::default();
    let mut hash = FNV_OFFSET;
    let (mut inserts, mut removes, mut gets, mut surrounded) = (0u64, 0u64, 0u64, 0u64);
    // Initial fill of the window around the origin.
    for cz in -radius..=radius {
        for cx in -radius..=radius {
            let key = (cx, cz);
            let chunk = Arc::clone(&pool[(rng.next() % 32) as usize]);
            mix(&mut hash, map.insert(key, chunk).is_some() as u64);
            inserts += 1;
            mix(&mut hash, pack(key));
        }
    }

    let mut centre = (0i32, 0i32);
    for &(dx, dz) in &[(1, 0), (0, 1), (-1, 0), (0, -1)] {
        for _ in 0..leg {
            let old = centre;
            centre = (centre.0 + dx, centre.1 + dz);
            // Leading strip enters, trailing strip leaves (axis-aligned step).
            for i in -radius..=radius {
                let (load_key, unload_key) = if dx == 1 {
                    (
                        (centre.0 + radius, centre.1 + i),
                        (old.0 - radius, old.1 + i),
                    )
                } else if dx == -1 {
                    (
                        (centre.0 - radius, centre.1 + i),
                        (old.0 + radius, old.1 + i),
                    )
                } else if dz == 1 {
                    (
                        (centre.0 + i, centre.1 + radius),
                        (old.0 + i, old.1 - radius),
                    )
                } else {
                    (
                        (centre.0 + i, centre.1 - radius),
                        (old.0 + i, old.1 + radius),
                    )
                };
                let chunk = Arc::clone(&pool[(rng.next() % 32) as usize]);
                mix(&mut hash, map.insert(load_key, chunk).is_some() as u64);
                inserts += 1;
                gets += 1;
                mix(&mut hash, map.get(&load_key).is_some() as u64);
                surrounded += 1;
                mix(&mut hash, map.surrounded(load_key) as u64);
                mix(&mut hash, map.remove(&unload_key).is_some() as u64);
                removes += 1;
                gets += 1;
                mix(&mut hash, map.contains_key(&unload_key) as u64);
            }
            // A few fixed-seed probes in and around the window.
            for _ in 0..4 {
                let span = u64::from((2 * radius + 3) as u32);
                let probe = (
                    centre.0 + (rng.next() % span) as i32 - radius - 1,
                    centre.1 + (rng.next() % span) as i32 - radius - 1,
                );
                gets += 1;
                mix(&mut hash, map.get(&probe).is_some() as u64);
                surrounded += 1;
                mix(&mut hash, map.surrounded(probe) as u64);
            }
            // Every 16th step, replace the centre column (payload-only path):
            // first with a fresh chunk, then with a non-fresh one, and mix the
            // fresh set after each, so dropping the stale-remove for a
            // non-fresh replacement of a fresh resident changes the hash even
            // if the column later unloads (which would clear the stale entry).
            if rng.next().is_multiple_of(16) {
                let fresh_chunk = Arc::clone(&pool[((rng.next() % 16) as usize) * 2]);
                mix(&mut hash, map.insert(centre, fresh_chunk).is_some() as u64);
                inserts += 1;
                let fresh_keys = map.fresh_keys_ordered();
                mix(&mut hash, fresh_keys.len() as u64);
                mix(&mut hash, fresh_keys.contains(&centre) as u64);
                let loaded_chunk = Arc::clone(&pool[((rng.next() % 16) as usize) * 2 + 1]);
                mix(&mut hash, map.insert(centre, loaded_chunk).is_some() as u64);
                inserts += 1;
                let fresh_keys = map.fresh_keys_ordered();
                mix(&mut hash, fresh_keys.len() as u64);
                mix(&mut hash, fresh_keys.contains(&centre) as u64);
            }
        }
    }

    // Final observable state: sorted membership plus neighbour answers.
    let mut keys: Vec<(i32, i32)> = map.keys().copied().collect();
    keys.sort_unstable();
    mix(&mut hash, keys.len() as u64);
    // The fresh keys themselves (sorted, so the mix does not depend on map
    // iteration order), not just their count: a stale or missing entry for
    // a surviving key changes the hash.
    let mut fresh_keys = map.fresh_keys_ordered();
    fresh_keys.sort_unstable();
    mix(&mut hash, fresh_keys.len() as u64);
    for &key in &fresh_keys {
        mix(&mut hash, pack(key));
    }
    for &key in &keys {
        mix(&mut hash, pack(key));
        surrounded += 1;
        mix(&mut hash, map.surrounded(key) as u64);
        gets += 1;
        mix(&mut hash, map.get(&key).is_some() as u64);
    }
    Outcome {
        hash,
        inserts,
        removes,
        gets,
        surrounded,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let started = Instant::now();
    let first = run(small);
    let second = run(small);
    assert_eq!(
        first.hash, second.hash,
        "state hash differs across repeats of the fixed-seed sequence"
    );
    let elapsed_ms = started.elapsed().as_millis();
    if json {
        println!(
            "{{\"bench\":\"chunk_map\",\"small\":{small},\"hash\":\"{:016x}\",\"inserts\":{},\"removes\":{},\"gets\":{},\"surrounded\":{},\"elapsed_ms\":{elapsed_ms}}}",
            first.hash, first.inserts, first.removes, first.gets, first.surrounded
        );
    } else {
        println!("chunk_map_bench small={small}");
        println!("hash        {:016x}", first.hash);
        println!("inserts     {}", first.inserts);
        println!("removes     {}", first.removes);
        println!("gets        {}", first.gets);
        println!("surrounded  {}", first.surrounded);
        println!("elapsed_ms  {elapsed_ms}");
    }
}
