//! Spawn-attempt quart lookup probe: `BiomeZoom::quart_at_block` over
//! deterministic spawn-like positions (random columns in a ring of
//! chunks, heightmap-style Y), the call natural spawning makes per
//! attempt through `zoomed()`/`zoomed_biome()`.
//!
//!     cargo run --release -p horizon-core --example spawning_bench -- [--small] [iterations]
//!
//! `--small` caps the loop at 200,000 iterations for callgrind, overriding
//! any iterations argument. The validation phase prints a
//! checksum over a fixed grid that must match between builds; the loop
//! checksum likewise folds every result so the work cannot be removed.
use horizon_core::{
    biome::{BiomeZoom, obfuscate_seed},
    position::BlockPos,
};
use std::time::Instant;

fn fold(checksum: &mut u64, quart: [i32; 3]) {
    for value in quart {
        *checksum = checksum
            .wrapping_mul(6364136223846793005)
            .wrapping_add(value as i64 as u64);
    }
}

fn main() {
    let mut iterations: u64 = 2_000_000;
    let mut small = false;
    for arg in std::env::args().skip(1) {
        if arg == "--small" || arg.starts_with("--small=") {
            small = true;
        } else if let Ok(n) = arg.parse() {
            iterations = n;
        }
    }
    // Applied after parsing so a trailing iterations argument cannot
    // silently turn a `--small` run into a full one.
    if small {
        iterations = 200_000;
    }
    let zoom = BiomeZoom::new(obfuscate_seed(0x5eed_1234));
    // Validation phase: fixed grid over several quart cells and fractions.
    let mut validation: u64 = 0;
    for x in -70..70 {
        for y in -20..60 {
            for z in -70..70 {
                fold(&mut validation, zoom.quart_at_block(BlockPos::new(x, y, z)));
            }
        }
    }
    // Loop phase: spawn-like attempts. One LCG step per attempt picks the
    // column in a 17x17 chunk ring and a Y near the surface band.
    let start = Instant::now();
    let mut checksum: u64 = 0;
    let mut state: u64 = 0x853c_49e6_748f_ea9b;
    for _ in 0..iterations {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bits = state >> 16;
        let cx = (bits as i64).rem_euclid(17) - 8;
        let cz = ((bits >> 8) as i64).rem_euclid(17) - 8;
        let x = cx * 16 + (bits & 15) as i64;
        let z = cz * 16 + ((bits >> 4) & 15) as i64;
        let y = 55 + ((bits >> 12) % 33) as i64;
        fold(
            &mut checksum,
            zoom.quart_at_block(BlockPos::new(x as i32, y as i32, z as i32)),
        );
    }
    let elapsed = start.elapsed();
    println!(
        "validation={validation} iterations={iterations} seconds={:.3} ns_per={:.1} checksum={checksum}",
        elapsed.as_secs_f64(),
        elapsed.as_nanos() as f64 / iterations.max(1) as f64,
    );
}
