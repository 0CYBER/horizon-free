//! Per-chunk carving-mask cost (`generate_carving_mask`, the production entry
//! chunk generation's carver stage drives) for the vanilla cave/canyon
//! carvers, without game resources: the carver definitions below carry the
//! vanilla provider shapes and values, decoded through `WorldCarver::from_json`
//! exactly as a biome's carver list is.
//!
//! ```
//! cargo run --release -p horizon-world --example carver_bench -- --json --repeats 7
//! cargo run --release -p horizon-world --example carver_bench -- --small   # callgrind-sized
//! ```
//!
//! Each case runs the full 17x17-origin mask generation for fixed seeds and
//! target chunks. The mask's columns are hashed (FNV-1a over x/z/min/max);
//! the hash is printed in both modes and the process exits non-zero if any
//! repeat's hash differs, so a changed mask can never pass silently.
use horizon_core::{carving::CarvingMask, position::ChunkPos};
use horizon_world::worldgen::{
    anchor::WorldGenerationContext,
    carver::{WorldCarver, generate_carving_mask},
};
use serde_json::{Value, json};
use std::{hint::black_box, sync::Arc, time::Instant};

#[path = "support/bench_support.rs"]
mod bench_support;
use bench_support::stats;

type Error = Box<dyn std::error::Error + Send + Sync>;

const OVERWORLD: WorldGenerationContext = WorldGenerationContext::new(-64, 384, 63);
const NETHER: WorldGenerationContext = WorldGenerationContext::new(0, 128, 32);

const CAVE: &str = r#"{"type":"minecraft:cave","probability":0.15,
    "count":{"type":"minecraft:very_biased_to_bottom","min_inclusive":0,"max_inclusive":14},
    "y":{"type":"minecraft:uniform","min_inclusive":{"above_bottom":8},"max_inclusive":{"absolute":180}},
    "thickness":{"type":"minecraft:trapezoid","min":0.0,"max":3.0,"plateau":1.0},
    "weird_thickness_bias":true,
    "room_vertical_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.1,"max_exclusive":0.9},
    "horizontal_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.7,"max_exclusive":1.4},
    "vertical_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.8,"max_exclusive":1.3},
    "floor_level":{"type":"minecraft:uniform","min_inclusive":-1.0,"max_exclusive":-0.4}}"#;
const CAVE_EXTRA: &str = r#"{"type":"minecraft:cave","probability":0.07,
    "count":{"type":"minecraft:very_biased_to_bottom","min_inclusive":0,"max_inclusive":14},
    "y":{"type":"minecraft:uniform","min_inclusive":{"above_bottom":8},"max_inclusive":{"absolute":47}},
    "thickness":{"type":"minecraft:trapezoid","min":0.0,"max":3.0,"plateau":1.0},
    "weird_thickness_bias":true,
    "room_vertical_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.1,"max_exclusive":0.9},
    "horizontal_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.7,"max_exclusive":1.4},
    "vertical_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.8,"max_exclusive":1.3},
    "floor_level":{"type":"minecraft:uniform","min_inclusive":-1.0,"max_exclusive":-0.4}}"#;
const NETHER_CAVE: &str = r#"{"type":"minecraft:cave","probability":0.2,
    "count":{"type":"minecraft:very_biased_to_bottom","min_inclusive":0,"max_inclusive":9},
    "y":{"type":"minecraft:uniform","min_inclusive":{"absolute":0},"max_inclusive":{"below_top":1}},
    "thickness":{"type":"minecraft:trapezoid","min":0.0,"max":6.0,"plateau":2.0},
    "room_vertical_radius_multiplier":0.5,
    "horizontal_radius_multiplier":1.0,
    "vertical_radius_multiplier":1.0,
    "start_vertical_radius_multiplier":5.0,
    "floor_level":-0.7}"#;
const CANYON: &str = r#"{"type":"minecraft:canyon","probability":0.01,
    "y":{"type":"minecraft:uniform","min_inclusive":{"absolute":10},"max_inclusive":{"absolute":67}},
    "vertical_rotation":{"type":"minecraft:uniform","min_inclusive":-0.125,"max_exclusive":0.125},
    "shape":{"distance_factor":{"type":"minecraft:uniform","min_inclusive":0.75,"max_exclusive":1.0},
        "thickness":{"type":"minecraft:trapezoid","min":0.0,"max":6.0,"plateau":2.0},
        "width_smoothness":3,
        "horizontal_radius_factor":{"type":"minecraft:uniform","min_inclusive":0.75,"max_exclusive":1.0},
        "vertical_radius_default_factor":1.0,
        "vertical_radius_center_factor":0.0,
        "y_scale":3.0}}"#;

struct Case {
    name: &'static str,
    context: WorldGenerationContext,
    carvers: Vec<Arc<WorldCarver>>,
}

fn carver(json: &str) -> Result<Arc<WorldCarver>, Error> {
    Ok(Arc::new(WorldCarver::from_json(json)?))
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// One full pass over (seed, target) for a case; returns the mask hash and
/// (columns, carved cells) totals so an empty mask cannot pass as "fast".
fn run_case(case: &Case, seeds: &[i64], targets: &[ChunkPos]) -> Result<(u64, u64, u64), Error> {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let (mut columns, mut cells) = (0u64, 0u64);
    for &seed in seeds {
        for &target in targets {
            let mask: CarvingMask =
                generate_carving_mask(seed, target, case.context, false, |_| {
                    Ok::<_, String>(case.carvers.as_slice())
                })
                .map_err(|error| error.to_string())?;
            black_box(&mask);
            for column in mask.columns() {
                columns += 1;
                cells += u64::from((column.max_y - column.min_y + 1).max(0) as u32);
                for value in [column.x, column.z, column.min_y, column.max_y] {
                    fnv(&mut hash, &value.to_le_bytes());
                }
            }
        }
    }
    Ok((hash, columns, cells))
}

fn main() -> Result<(), Error> {
    let mut json = false;
    let mut small = false;
    let mut repeats = 7usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--small" | "--callgrind" => small = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .and_then(|arg| arg.parse().ok())
                    .filter(|&n| n > 0)
                    .expect("--repeats requires a positive integer");
            }
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    if small {
        repeats = 1;
    }
    let (seeds, targets): (&[i64], &[ChunkPos]) = if small {
        (&[3], &[ChunkPos::new(0, 0)])
    } else {
        (
            &[3, 0x0123_4567_89ab_cdef, -987_654_321],
            &[
                ChunkPos::new(0, 0),
                ChunkPos::new(17, -9),
                ChunkPos::new(-33, 41),
                ChunkPos::new(1000, -1000),
            ],
        )
    };
    let cases = vec![
        Case {
            name: "cave",
            context: OVERWORLD,
            carvers: vec![carver(CAVE)?],
        },
        Case {
            name: "cave_extra",
            context: OVERWORLD,
            carvers: vec![carver(CAVE_EXTRA)?],
        },
        Case {
            name: "canyon",
            context: OVERWORLD,
            carvers: vec![carver(CANYON)?],
        },
        Case {
            name: "cave+canyon",
            context: OVERWORLD,
            carvers: vec![carver(CAVE)?, carver(CANYON)?],
        },
        Case {
            name: "nether_cave",
            context: NETHER,
            carvers: vec![carver(NETHER_CAVE)?],
        },
    ];
    let chunks_per_pass = (seeds.len() * targets.len()) as f64;
    // Untimed warm-up pass over the full case set.
    for case in &cases {
        run_case(case, seeds, targets)?;
    }
    let mut rows: Vec<Value> = Vec::new();
    for case in &cases {
        let mut samples = Vec::with_capacity(repeats);
        let mut hashes = Vec::with_capacity(repeats);
        let (mut columns, mut cells) = (0u64, 0u64);
        for _ in 0..repeats {
            let start = Instant::now();
            let (hash, cols, carved) = run_case(case, seeds, targets)?;
            samples.push(start.elapsed().as_secs_f64() * 1e9 / chunks_per_pass);
            hashes.push(hash);
            (columns, cells) = (cols, carved);
        }
        if hashes.iter().any(|&hash| hash != hashes[0]) {
            eprintln!(
                "carver_bench: mask hash differs across repeats for {}: {hashes:016x?}",
                case.name
            );
            std::process::exit(1);
        }
        rows.push(json!({
            "case": case.name,
            "generate_mask": stats(&samples),
            "hash": format!("{:016x}", hashes[0]),
            "columns_per_chunk": columns as f64 / chunks_per_pass,
            "carved_cells_per_chunk": cells as f64 / chunks_per_pass,
        }));
    }
    if json {
        println!(
            "{}",
            json!({
                "benchmark": "carver",
                "unit": "ns/chunk",
                "chunks_per_pass": chunks_per_pass as usize,
                "small": small,
                "cases": rows,
            })
        );
    } else {
        println!("Carver mask generation (ns/chunk; {repeats} repeats)");
        for row in &rows {
            let generate = &row["generate_mask"];
            println!(
                "{:>12}: median {:.0} ns/chunk (MAD {:.0}), hash {}, {:.1} carved cells/chunk",
                row["case"].as_str().unwrap(),
                generate["median"].as_f64().unwrap(),
                generate["mad"].as_f64().unwrap(),
                row["hash"].as_str().unwrap(),
                row["carved_cells_per_chunk"].as_f64().unwrap(),
            );
        }
    }
    Ok(())
}
