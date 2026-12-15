//! Server chunk-send encode path, without sockets or prepared resources.
//! cargo run --release -p horizon-client-lib --example chunk_send_bench -- [--json] [--small] [--repeats N] [--passes N]
//!
//! Times what the hub does before a chunk body reaches the socket, on a fixed
//! synthetic chunk set (empty / single-valued / two-state / high-entropy
//! sections, varied biomes and light, chest block entities):
//! `biome_data`, `light_update` (light layers + masks), `body_alone` (the full
//! LevelChunkWithLight body: palette sections, heightmaps, light, entities),
//! and a zlib level-6 pass over the bodies (the compression handoff).
//! Heightmaps are empty here (no save tables); `chunk_encoding_bench` covers
//! them with real tables when resources are present. Every phase's output is
//! SHA-256 hashed twice from fresh encoders and must match, or this exits 1.
//! `--small` (4 chunks, 1 pass, 1 repeat) is the callgrind mode.
extern crate horizon_client_lib as horizon_client;
use horizon_client::{
    chunk::{BIOME_STRATEGY, Chunk, Light, Section},
    containers::BlockEntity,
    items::ItemStack,
    lan::chunks::ChunkEncoder,
    section_mask::SectionMask,
};
use horizon_core::paletted::PalettedContainer;
use horizon_protocol::registry::Builtin;
use sha2::{Digest, Sha256};
use std::{hint::black_box, sync::Arc, time::Instant};

const AIR: u32 = 0;
const STONE: u32 = 1;
const WATER: u32 = 2;
const CHEST: u32 = 3;
const STATES: u32 = 260;
const BIOMES: [&str; 3] = ["minecraft:plains", "minecraft:desert", "minecraft:ocean"];

fn encoder() -> ChunkEncoder {
    let states = (0..STATES).map(|i| {
        let name = match i {
            0 => "minecraft:air".to_owned(),
            1 => "minecraft:stone".to_owned(),
            2 => "minecraft:water".to_owned(),
            3 => "minecraft:chest".to_owned(),
            _ => format!("minecraft:bench_state_{i}"),
        };
        (Arc::<str>::from(name), i == WATER)
    });
    let builtin = Builtin::parse(
        r#"{"minecraft:block_entity_type":{"entries":{"minecraft:chest":{"protocol_id":1}}}}"#,
    )
    .expect("builtin fixture");
    let names: Vec<String> = BIOMES.iter().map(|s| (*s).to_owned()).collect();
    ChunkEncoder::new(states, &builtin, &names, &names)
}

fn local_index(x: usize, y: usize, z: usize) -> usize {
    (y << 8) | (z << 4) | x
}

fn chest(chunk: &mut Chunk, sx: i32, sy: usize, _sz: i32) {
    let (lx, ly, lz) = (3usize, 5usize, 9usize);
    let section = Arc::make_mut(&mut chunk.sections[sy]);
    section.set(local_index(lx, ly, lz), CHEST);
    let pos = (
        sx * 16 + lx as i32,
        chunk.min_y() + sy as i32 * 16 + ly as i32,
        chunk.z * 16 + lz as i32,
    );
    chunk.block_entities.push((
        pos,
        BlockEntity::Chest(vec![Some(ItemStack::new("minecraft:apple", 1))]),
    ));
}

fn fixture(count: usize) -> Vec<Chunk> {
    (0..count)
        .map(|idx| {
            let (x, z) = (idx as i32, 0);
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            for sy in 0..chunk.sections.len() {
                let filled = match idx % 5 {
                    0 => false,
                    1 => sy < 8,
                    2 => sy < 12,
                    3 => true,
                    _ => sy % 2 == 0,
                };
                if !filled {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[sy]);
                let values = std::array::from_fn(|i| match idx % 5 {
                    1 => STONE,
                    2 => {
                        if (i + sy * 3 + idx) % 37 < 17 {
                            STONE
                        } else {
                            WATER
                        }
                    }
                    3 => 4 + (((i * 31 + sy * 7) % 253) as u32),
                    _ => {
                        if (i + sy) % 11 == 0 {
                            STONE
                        } else {
                            AIR
                        }
                    }
                });
                section.blocks = Section::from_blocks(&values);
                let mut biomes = PalettedContainer::new(BIOME_STRATEGY, 0);
                for cell in 0..64 {
                    biomes.set(cell, ((cell + sy + idx) % BIOMES.len()) as u32);
                }
                section.biomes = biomes;
                if idx % 5 == 3 {
                    section.light = Light::packed(Box::new(std::array::from_fn(|i| {
                        ((i % 13) as u8) | (((i / 7) % 16) as u8) << 4
                    })));
                } else if sy >= 12 {
                    section.light = Light::Uniform(0);
                }
            }
            if idx % 5 == 2 {
                chest(&mut chunk, x, 4, z);
                chest(&mut chunk, x, 9, z);
            }
            chunk
        })
        .collect()
}

fn bodies(encoder: &ChunkEncoder, chunks: &[Chunk]) -> Vec<Vec<u8>> {
    chunks.iter().map(|c| encoder.body_alone(c)).collect()
}

fn biome_buffers(encoder: &ChunkEncoder, chunks: &[Chunk]) -> Vec<Vec<u8>> {
    chunks
        .iter()
        .map(|c| encoder.biome_data(c).buffer)
        .collect()
}

fn light_buffers(encoder: &ChunkEncoder, chunks: &[Chunk]) -> Vec<Vec<u8>> {
    chunks
        .iter()
        .map(|c| encoder.light_update(c, SectionMask::ALL))
        .collect()
}

fn compressed(bodies: &[Vec<u8>]) -> Vec<Vec<u8>> {
    use flate2::{Compress, Compression, FlushCompress, Status};
    let mut z = Compress::new(Compression::new(6), true);
    bodies
        .iter()
        .map(|body| {
            z.reset();
            let mut out = Vec::with_capacity(body.len() + (body.len() >> 10) + 72);
            let mut flush = FlushCompress::None;
            loop {
                let offset = z.total_in() as usize;
                if offset == body.len() {
                    flush = FlushCompress::Finish;
                }
                if out.capacity() - out.len() < 64 {
                    out.reserve(32 << 10);
                }
                if z.compress_vec(&body[offset..], &mut out, flush)
                    .expect("zlib")
                    == Status::StreamEnd
                {
                    break;
                }
            }
            out
        })
        .collect()
}

fn digest(parts: &[Vec<u8>]) -> (String, usize) {
    let mut hasher = Sha256::new();
    let mut bytes = 0;
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
        bytes += part.len();
    }
    (format!("{:x}", hasher.finalize()), bytes)
}

fn stats(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = samples[samples.len() / 2];
    let mut deviation: Vec<f64> = samples.iter().map(|s| (s - median).abs()).collect();
    deviation.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (median, deviation[deviation.len() / 2])
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str, default: usize| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let small = flag("--small");
    let json = flag("--json");
    let repeats = value("--repeats", if small { 1 } else { 7 }).max(1);
    let passes = value("--passes", if small { 1 } else { 20 }).max(1);
    let chunks = fixture(if small { 4 } else { 32 });

    // Reference outputs from two fresh encoders must be byte-identical.
    let reference_bodies = bodies(&encoder(), &chunks);
    let phase_outputs: Vec<(&str, Vec<Vec<u8>>, Vec<Vec<u8>>)> = vec![
        (
            "biomes",
            biome_buffers(&encoder(), &chunks),
            biome_buffers(&encoder(), &chunks),
        ),
        (
            "light_masks",
            light_buffers(&encoder(), &chunks),
            light_buffers(&encoder(), &chunks),
        ),
        (
            "body",
            reference_bodies.clone(),
            bodies(&encoder(), &chunks),
        ),
    ];
    let compressed_ref = compressed(&reference_bodies);
    let mut phases = Vec::new();
    for (name, first, second) in &phase_outputs {
        let (hash, bytes) = digest(first);
        if digest(second).0 != hash {
            eprintln!("chunk_send_bench: {name} output differs between fresh encoders");
            std::process::exit(1);
        }
        phases.push((*name, hash, bytes));
    }
    let (hash, bytes) = digest(&compressed_ref);
    if digest(&compressed(&bodies(&encoder(), &chunks))).0 != hash {
        eprintln!("chunk_send_bench: compressed output differs between fresh encoders");
        std::process::exit(1);
    }
    phases.push(("zlib6_handoff", hash, bytes));

    let mut results = Vec::new();
    let timed = encoder();
    for (name, _, _) in &phase_outputs {
        let mut samples = Vec::with_capacity(repeats);
        let mut retained: Option<Vec<Vec<u8>>> = None;
        for _ in 0..repeats {
            let start = Instant::now();
            for _ in 0..passes {
                let out = match *name {
                    "biomes" => biome_buffers(&timed, &chunks),
                    "light_masks" => light_buffers(&timed, &chunks),
                    _ => bodies(&timed, &chunks),
                };
                black_box(&out);
                retained = Some(out);
            }
            samples.push(start.elapsed().as_secs_f64() * 1e9 / (passes * chunks.len()) as f64);
        }
        // Validate the timed encoder's own output, not a fresh encoder's.
        let expected = phases.iter().find(|(n, _, _)| n == name).unwrap().1.clone();
        if digest(retained.as_deref().unwrap()).0 != expected {
            eprintln!("chunk_send_bench: {name} timed output differs from reference");
            std::process::exit(1);
        }
        let (median, mad) = stats(&mut samples);
        results.push((*name, median, mad));
    }
    let mut samples = Vec::with_capacity(repeats);
    let mut retained: Option<Vec<Vec<u8>>> = None;
    for _ in 0..repeats {
        let start = Instant::now();
        for _ in 0..passes {
            let out = compressed(&reference_bodies);
            black_box(&out);
            retained = Some(out);
        }
        samples.push(start.elapsed().as_secs_f64() * 1e9 / (passes * chunks.len()) as f64);
    }
    let expected = phases
        .iter()
        .find(|(n, _, _)| *n == "zlib6_handoff")
        .unwrap()
        .1
        .clone();
    if digest(retained.as_deref().unwrap()).0 != expected {
        eprintln!("chunk_send_bench: zlib6_handoff timed output differs from reference");
        std::process::exit(1);
    }
    let (median, mad) = stats(&mut samples);
    results.push(("zlib6_handoff", median, mad));

    // A final encode with the timed encoder must still match, so a polluted
    // cache cannot pass.
    let (hash, _) = phases
        .iter()
        .find(|(n, _, _)| *n == "body")
        .map(|(_, h, b)| (h.clone(), *b))
        .unwrap();
    if digest(&bodies(&timed, &chunks)).0 != hash {
        eprintln!("chunk_send_bench: body output changed after timing");
        std::process::exit(1);
    }

    if json {
        let list: Vec<_> = results
            .iter()
            .map(|(name, median, mad)| {
                let (_, hash, bytes) = phases.iter().find(|(n, _, _)| n == name).unwrap();
                serde_json::json!({
                    "phase": name, "ns_per_chunk_median": median,
                    "ns_per_chunk_mad": mad, "bytes": bytes, "sha256": hash,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "bench": "chunk_send", "chunks": chunks.len(), "small": small,
                "repeats": repeats, "passes": passes,
                "heightmaps": "empty (no save tables)",
                "phases": list,
            })
        );
    } else {
        for (name, median, mad) in &results {
            let (_, hash, bytes) = phases.iter().find(|(n, _, _)| n == name).unwrap();
            println!("{name}: {median:.1} ns/chunk (MAD {mad:.1}), {bytes} bytes, sha256 {hash}");
        }
    }
}
