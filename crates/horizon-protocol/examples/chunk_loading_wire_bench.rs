//! Deterministic chunk wire decode/install bench (Phase 0, Chunk Loading swarm).
//!
//! Measures, per chunk, the client-side wire path at the protocol layer:
//! `LevelChunkWithLight` decode, section PalettedContainer decode, light
//! mask/layer unpack, protocol-level install into a map, and the mesh-input
//! 3x3 neighbour assembly analogue. Fixtures are synthetic and fixed-seed:
//! no server resources or prepared assets are needed. Encode happens once,
//! untimed, through the real `Section`/`ChunkData`/`LevelChunkWithLight`
//! writers; the wire is hashed (SHA-256) and the fully expanded loaded state
//! (every block/biome id and every light nibble) is hashed and checked
//! against a hash computed from the fixture values themselves, twice, so a
//! mismatch exits non-zero instead of reporting a faster wrong decode.
//!
//! The real client column conversion (`column_with_scratch`,
//! `crates/horizon-client/src/game/network/remote_chunks.rs:538`) and its
//! `World` install are likewise client-crate work; the install phase below
//! is the protocol-level `HashMap` analogue and is named as such.
//!
//! Two phases are deliberately NOT faked here:
//! - The real client `Region`/`borrow` mesh input and `Streaming` async
//!   loader live in `horizon-client-render`
//!   (`mesher.rs:3583` `pub type Region`, `streaming.rs:64` `ChunkGenerator`,
//!   `:891` `Streaming`, `:1561` `WorkerContext`, whose fields require
//!   `Arc<Assets>`/`Arc<RenderAssets>`/`Arc<MeshTables>`/`Arc<LightTables>`).
//!   `horizon-protocol` cannot depend on that crate, and building a
//!   `WorkerContext` needs prepared resources, so the true client phases are
//!   reported as skipped (see `skipped_reason` in the JSON). The protocol
//!   analogue of Region assembly (3x3 `Arc` map lookups + `as_deref` borrow
//!   view) is measured separately and named as such.
//! - `--resources` is accepted for CLI compatibility but changes nothing in
//!   this crate: there are no `Assets`/`MeshTables` types to load it into.
//!
//! ```text
//! cargo run --release -p horizon-protocol --example chunk_loading_wire_bench -- --json --repeats 7
//! cargo run --release -p horizon-protocol --example chunk_loading_wire_bench -- --small   # callgrind/cachegrind
//! ```
use horizon_protocol::{
    buf::{Codec, Reader, Writer, set_bit},
    chunk::{BIOMES, BLOCKS, ChunkData, LightData, Paletted, Section, Strategy, nibble},
    packets::play::LevelChunkWithLight,
};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, hint::black_box, sync::Arc, time::Instant};

const SECTIONS: usize = 24; // overworld height -64..320
const LIGHT_SECTIONS: usize = 26; // one padding section below and above
const BLOCK_BITS: u8 = 15;
const BIOME_BITS: u8 = 7;

/// Small fixed-seed LCG (Knuth MMIX constants); fixture generation only.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 11
    }
    fn below(&mut self, n: u64) -> u32 {
        (self.next() % n) as u32
    }
}

struct Fixtures {
    wires: Vec<Vec<u8>>,
    wire_hash: String,
    wire_bytes: usize,
    /// Hash of the expanded values the fixtures were built from (the oracle),
    /// in canonical chunk/section/entry order.
    expected_loaded_hash: String,
    /// Hash of every expanded light nibble in canonical order, built by
    /// splitting each fixture layer byte directly (never via `nibble`), so a
    /// wrong index inside `nibble` cannot pass by leaving packed bytes and
    /// the periodic-gradient sum unchanged.
    expected_light_nibbles_hash: String,
}

/// Feed one fixture layer's nibbles (low nibble first) into `h`.
fn hash_layer_nibbles(h: &mut Sha256, layer: &[u8]) {
    h.update([0xFD]);
    for &b in layer {
        h.update([b & 15, b >> 4]);
    }
}

fn light_gradient(chunk: usize, light_section: usize, present: bool) -> Vec<u8> {
    if !present {
        return vec![0; 2048];
    }
    (0..2048)
        .map(|byte| {
            let lo = ((byte * 2) * 7 + light_section * 13 + chunk * 5) % 16;
            let hi = (((byte * 2 + 1) * 7 + light_section * 13 + chunk * 5) % 16) << 4;
            (lo | hi) as u8
        })
        .collect()
}

fn fixture_values(chunk: usize, sy: usize, seed: u64) -> (Vec<i32>, Vec<i32>) {
    let mut rng = Lcg(seed ^ ((chunk as u64) << 32) ^ (sy as u64 * 0x9E37_79B9));
    let blocks: Vec<i32> = match (chunk + sy) % 6 {
        0 => vec![0; BLOCKS],                       // empty section, single-valued air
        1 => vec![1 + (chunk % 40) as i32; BLOCKS], // single-valued stone-like
        2 => (0..BLOCKS)
            .map(|i| if i % 37 < 17 { 1 } else { 42 }) // stone/water style mix
            .collect(),
        3 => (0..BLOCKS).map(|_| rng.below(200) as i32 + 1).collect(), // ~200-entry palette
        4 => (0..BLOCKS)
            .map(|i| ((i * 37 + chunk) % 613) as i32) // >256 distinct: global palette
            .collect(),
        _ => (0..BLOCKS).map(|i| ((i / 64) % 8) as i32 + 1).collect(), // runs of 8 ids
    };
    let biomes: Vec<i32> = match (chunk * 3 + sy) % 4 {
        0 => vec![(chunk % 5) as i32; BIOMES],
        1 => (0..BIOMES).map(|i| (i % 2) as i32).collect(),
        2 => (0..BIOMES).map(|i| ((i * 3) % 8) as i32).collect(),
        _ => (0..BIOMES).map(|i| i as i32).collect(), // 64 distinct: global biome palette
    };
    (blocks, biomes)
}

fn heightmaps(chunk: usize, seed: u64) -> Vec<(i32, Vec<i64>)> {
    let mut rng = Lcg(seed.wrapping_add(chunk as u64 * 7919));
    [1, 4, 5, 7]
        .iter()
        .map(|&kind| (kind, (0..37).map(|_| rng.next() as i64).collect()))
        .collect()
}

fn build_fixtures(seed: u64, chunks: usize) -> Fixtures {
    let mut expected = Sha256::new();
    let mut expected_nibbles = Sha256::new();
    let mut wire_hasher = Sha256::new();
    let mut wires = Vec::with_capacity(chunks);
    let mut wire_bytes = 0;
    for chunk in 0..chunks {
        let x = (chunk % 8) as i32;
        let z = (chunk / 8) as i32;
        let (x0, z0) = (x, z);
        let maps = heightmaps(chunk, seed);
        expected.update(x0.to_le_bytes());
        expected.update(z0.to_le_bytes());
        for (kind, longs) in &maps {
            expected.update(kind.to_le_bytes());
            for l in longs {
                expected.update(l.to_le_bytes());
            }
        }
        let mut sections = Vec::with_capacity(SECTIONS);
        for sy in 0..SECTIONS {
            let (blocks, biomes) = fixture_values(chunk, sy, seed);
            let non_empty = blocks.iter().filter(|&&v| v != 0).count() as i16;
            let fluids = blocks.iter().filter(|&&v| v == 42).count() as i16;
            expected.update(non_empty.to_le_bytes());
            expected.update(fluids.to_le_bytes());
            for v in &blocks {
                expected.update(v.to_le_bytes());
            }
            for v in &biomes {
                expected.update(v.to_le_bytes());
            }
            sections.push(Section {
                non_empty,
                fluids,
                states: Paletted::from_values(&blocks, Strategy::Blocks, BLOCK_BITS),
                biomes: Paletted::from_values(&biomes, Strategy::Biomes, BIOME_BITS),
            });
        }
        let mut light = LightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky: Vec::new(),
            block: Vec::new(),
        };
        for i in 0..LIGHT_SECTIONS {
            // Sky: present except every 7th (empty) and every 11th (absent).
            if i % 11 == 10 {
                expected.update([0xFE]); // absent: neither mask bit
                expected_nibbles.update([0xFE]);
            } else if i % 7 == 6 {
                set_bit(&mut light.empty_sky_mask, i);
                expected.update([0xFD]);
                expected.update([0u8; 2048]); // layers() resolves empty to zeroes
                hash_layer_nibbles(&mut expected_nibbles, &[0u8; 2048]);
            } else {
                set_bit(&mut light.sky_mask, i);
                let layer = light_gradient(chunk, i, true);
                expected.update([0xFD]);
                expected.update(&layer);
                hash_layer_nibbles(&mut expected_nibbles, &layer);
                light.sky.push(layer);
            }
            // Block: present / empty / absent rotating by thirds.
            match i % 3 {
                0 => {
                    set_bit(&mut light.block_mask, i);
                    let layer = light_gradient(chunk, i + 100, true);
                    expected.update([0xFD]);
                    expected.update(&layer);
                    hash_layer_nibbles(&mut expected_nibbles, &layer);
                    light.block.push(layer);
                }
                1 => {
                    set_bit(&mut light.empty_block_mask, i);
                    expected.update([0xFD]);
                    expected.update([0u8; 2048]);
                    hash_layer_nibbles(&mut expected_nibbles, &[0u8; 2048]);
                }
                _ => {
                    expected.update([0xFE]);
                    expected_nibbles.update([0xFE]);
                }
            }
        }
        let packet = LevelChunkWithLight {
            x,
            z,
            chunk: ChunkData {
                heightmaps: maps,
                buffer: ChunkData::from_sections(&sections),
                block_entities: Vec::new(),
            },
            light,
        };
        let mut w = Writer::new();
        LevelChunkWithLight::write(&packet, &mut w);
        wire_hasher.update(&w.data);
        wire_bytes += w.data.len();
        wires.push(w.data);
    }
    Fixtures {
        wires,
        wire_hash: format!("{:x}", wire_hasher.finalize()),
        wire_bytes,
        expected_loaded_hash: format!("{:x}", expected.finalize()),
        expected_light_nibbles_hash: format!("{:x}", expected_nibbles.finalize()),
    }
}

/// One protocol-level installed column: decoded sections plus resolved light
/// layers (the `horizon-protocol` analogue of a client `Chunk` slot).
struct Installed {
    x: i32,
    z: i32,
    heightmaps: Vec<(i32, Vec<i64>)>,
    sections: Vec<Section>,
    light: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)>,
}

fn decode_packet(wire: &[u8]) -> Result<(LevelChunkWithLight, Vec<Section>), String> {
    let packet = LevelChunkWithLight::read(&mut Reader::new(wire)).map_err(|e| e.to_string())?;
    let sections = packet
        .chunk
        .sections(SECTIONS, BLOCK_BITS, BIOME_BITS)
        .map_err(|e| e.to_string())?;
    Ok((packet, sections))
}

fn loaded_hash(installed: &[Arc<Installed>]) -> String {
    let mut h = Sha256::new();
    for c in installed {
        h.update(c.x.to_le_bytes());
        h.update(c.z.to_le_bytes());
        for (kind, longs) in &c.heightmaps {
            h.update(kind.to_le_bytes());
            for l in longs {
                h.update(l.to_le_bytes());
            }
        }
        for s in &c.sections {
            h.update(s.non_empty.to_le_bytes());
            h.update(s.fluids.to_le_bytes());
            for i in 0..BLOCKS {
                h.update(s.states.get(i).to_le_bytes());
            }
            for i in 0..BIOMES {
                h.update(s.biomes.get(i).to_le_bytes());
            }
        }
        for (sky, block) in &c.light {
            for layer in [sky, block] {
                match layer {
                    Some(bytes) => {
                        h.update([0xFD]);
                        h.update(bytes);
                    }
                    None => h.update([0xFE]),
                }
            }
        }
    }
    format!("{:x}", h.finalize())
}

/// Hash of the installed light layers expanded through `nibble`, in the same
/// canonical order the fixture oracle uses. This is what makes a wrong
/// `nibble` index fail verification even when packed bytes are unchanged.
fn light_nibbles_hash(installed: &[Arc<Installed>]) -> String {
    let mut h = Sha256::new();
    for c in installed {
        for (sky, block) in &c.light {
            for layer in [sky, block] {
                match layer {
                    Some(bytes) => {
                        h.update([0xFD]);
                        for i in 0..BLOCKS {
                            h.update([nibble(bytes, i)]);
                        }
                    }
                    None => h.update([0xFE]),
                }
            }
        }
    }
    format!("{:x}", h.finalize())
}

fn wire_decode_pass(wires: &[Vec<u8>]) -> u64 {
    let mut sink = 0u64;
    for wire in wires {
        let (packet, sections) = decode_packet(wire).expect("fixture wire must decode");
        sink += sections.len() as u64;
        for s in &sections {
            sink += s.states.palette.len() as u64 + s.states.data.len() as u64;
            sink += s.biomes.palette.len() as u64 + s.biomes.data.len() as u64;
        }
        sink += packet.chunk.heightmaps.len() as u64;
    }
    sink
}

fn light_unpack_pass(packets_light: &[LightData]) -> u64 {
    let mut sink = 0u64;
    for light in packets_light {
        for (sky, block) in light.layers(LIGHT_SECTIONS) {
            for layer in [sky, block].into_iter().flatten() {
                for i in 0..BLOCKS {
                    sink += u64::from(nibble(&layer, i));
                }
            }
        }
    }
    sink
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[mid - 1].midpoint(values[mid])
    } else {
        values[mid]
    }
}

fn stats_json(numeric_samples: &[f64]) -> serde_json::Value {
    let mut sorted = numeric_samples.to_vec();
    let med = median(&mut sorted);
    let mut devs: Vec<f64> = numeric_samples.iter().map(|s| (s - med).abs()).collect();
    let mad = median(&mut devs);
    serde_json::json!({
        "samples_ns_per_chunk": numeric_samples,
        "median_ns_per_chunk": med,
        "mad_ns_per_chunk": mad,
        "mad_over_median": if med != 0.0 { mad / med.abs() } else { 0.0 },
    })
}

/// Time `pass` for `repeats` samples, each sample averaging `passes` passes.
/// Returns per-chunk samples and asserts every pass returns the same sink.
fn time_phase<F: FnMut() -> u64>(
    name: &str,
    chunks: f64,
    repeats: usize,
    passes: usize,
    mut pass: F,
) -> Vec<f64> {
    let expected_sink = pass();
    assert_eq!(
        black_box(expected_sink),
        expected_sink,
        "{name}: warmup sink"
    );
    let mut samples = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let start = Instant::now();
        let mut sink = 0u64;
        for _ in 0..passes {
            sink += pass();
        }
        let elapsed = start.elapsed().as_secs_f64();
        assert_eq!(
            sink,
            expected_sink * passes as u64,
            "{name}: sink changed between repeats"
        );
        samples.push(elapsed * 1e9 / (passes as f64 * chunks));
    }
    samples
}

/// The value after the flag at `*i`, advancing past it. A following option
/// (or nothing) is not a value: `--repeats --json` must fail, not silently
/// keep the default and drop `--json`, and `--resources -h` must not eat the
/// help flag as its path. No value here legitimately starts with `-`
/// (numbers are unsigned, paths are ordinary), so any leading `-` fails.
fn required_value(args: &[String], i: &mut usize, flag: &str) -> String {
    *i += 1;
    match args.get(*i) {
        Some(v) if !v.starts_with('-') => v.clone(),
        _ => {
            eprintln!("{flag} requires a value");
            std::process::exit(2);
        }
    }
}

fn parse_value<T: std::str::FromStr>(flag: &str, v: &str) -> T {
    v.parse().unwrap_or_else(|_| {
        eprintln!("invalid value for {flag}: {v}");
        std::process::exit(2);
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut json = false;
    let mut small = false;
    let mut repeats: usize = 7;
    let mut passes: usize = 20;
    let mut seed: u64 = 0xC0FFEE;
    let mut chunks: usize = 32;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--repeats" => {
                let v = required_value(&args, &mut i, "--repeats");
                repeats = parse_value("--repeats", &v);
            }
            "--passes" => {
                let v = required_value(&args, &mut i, "--passes");
                passes = parse_value("--passes", &v);
            }
            "--seed" => {
                let v = required_value(&args, &mut i, "--seed");
                seed = parse_value("--seed", &v);
            }
            "--chunks" => {
                let v = required_value(&args, &mut i, "--chunks");
                chunks = parse_value("--chunks", &v);
            }
            "--resources" => {
                // Accepted (and required to carry a path), unused in this
                // crate: see module docs.
                let _ = required_value(&args, &mut i, "--resources");
            }
            "--help" | "-h" => {
                println!(
                    "usage: chunk_loading_wire_bench [--json] [--repeats N] [--passes N] [--seed N] [--chunks N] [--small] [--resources PATH]"
                );
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    if small {
        chunks = chunks.min(4);
        passes = 1;
        repeats = repeats.min(3);
    }
    if repeats == 0 || passes == 0 || chunks == 0 {
        eprintln!("--repeats, --passes and --chunks must be positive");
        std::process::exit(2);
    }

    // Fixture setup (untimed), built twice: wire must be byte-identical.
    let fx = build_fixtures(seed, chunks);
    let fx2 = build_fixtures(seed, chunks);
    if fx.wire_hash != fx2.wire_hash || fx.wires != fx2.wires {
        eprintln!("FAIL: fixture rebuild produced different wire bytes");
        std::process::exit(1);
    }
    // Verification decode (untimed): expanded loaded state hash must match the
    // oracle hash computed from the fixture values. Computed twice.
    let verify = |wires: &[Vec<u8>]| -> (Vec<Arc<Installed>>, Vec<LightData>, String, String) {
        let mut installed = Vec::with_capacity(wires.len());
        let mut lights = Vec::with_capacity(wires.len());
        for wire in wires {
            let (packet, sections) = decode_packet(wire).expect("fixture wire must decode");
            lights.push(packet.light.clone());
            installed.push(Arc::new(Installed {
                x: packet.x,
                z: packet.z,
                heightmaps: packet.chunk.heightmaps.clone(),
                sections,
                light: packet.light.layers(LIGHT_SECTIONS),
            }));
        }
        let hash = loaded_hash(&installed);
        let nibbles = light_nibbles_hash(&installed);
        (installed, lights, hash, nibbles)
    };
    let (installed, lights, loaded, nibbles) = verify(&fx.wires);
    let (_, _, loaded2, nibbles2) = verify(&fx.wires);
    if loaded != fx.expected_loaded_hash || loaded2 != loaded {
        eprintln!(
            "FAIL: loaded-state hash mismatch\n  decoded:  {loaded}\n  decoded2: {loaded2}\n  expected: {}",
            fx.expected_loaded_hash
        );
        std::process::exit(1);
    }
    if nibbles != fx.expected_light_nibbles_hash || nibbles2 != nibbles {
        eprintln!(
            "FAIL: expanded light-nibble hash mismatch\n  decoded:  {nibbles}\n  decoded2: {nibbles2}\n  expected: {}",
            fx.expected_light_nibbles_hash
        );
        std::process::exit(1);
    }

    let n = chunks as f64;
    let mut phases: Vec<serde_json::Value> = Vec::new();
    let record = |name: &str, per: &str, samples: Vec<f64>, phases: &mut Vec<serde_json::Value>| {
        if json {
            let mut v = serde_json::json!({"phase": name, "per": per});
            v["ns"] = stats_json(&samples);
            phases.push(v);
        } else {
            let mut sorted = samples.clone();
            let med = median(&mut sorted);
            println!(
                "{name:<48} {med:>12.1} ns/{per}  (samples: {})",
                samples
                    .iter()
                    .map(|s| format!("{s:.0}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    };

    // (a)+(b) Wire decode: packet parse + section PalettedContainer decode.
    let samples = time_phase("wire_decode", n, repeats, passes, || {
        wire_decode_pass(&fx.wires)
    });
    record(
        "wire_decode_packet_and_sections",
        "chunk",
        samples,
        &mut phases,
    );

    // (c) Light decode/unpack: mask resolution via layers() + nibble expansion.
    let samples = time_phase("light_unpack", n, repeats, passes, || {
        light_unpack_pass(&lights)
    });
    record(
        "light_decode_layers_and_nibbles",
        "chunk",
        samples,
        &mut phases,
    );

    // (d) Protocol-level install: Arc insert into the world map. This is the
    // `horizon-protocol` analogue of `world.chunks.insert(.., Arc::new(chunk))`
    // (client `World`); the real client install is not reachable from here.
    let install_phase = |installed: &[Arc<Installed>]| -> u64 {
        let mut map: HashMap<(i32, i32), Arc<Installed>> = HashMap::with_capacity(installed.len());
        for c in installed {
            map.insert((c.x, c.z), c.clone());
        }
        black_box(&map);
        map.len() as u64
            + map
                .keys()
                .map(|&(x, z)| (x as i64 * 31 + z as i64) as u64)
                .sum::<u64>()
    };
    let samples = time_phase("install", n, repeats, passes, || install_phase(&installed));
    record(
        "install_into_map_protocol_level",
        "chunk",
        samples,
        &mut phases,
    );

    // (e) Mesh-input assembly analogue: 3x3 neighbour Arc lookups + borrow
    // view (`as_deref` array map, mirroring `mesher::borrow` at
    // horizon-client-render/src/mesher.rs:3584) for inner chunks only.
    // Full meshing is out of scope and needs Assets/MeshTables.
    let world_map: HashMap<(i32, i32), Arc<Installed>> =
        installed.iter().map(|c| ((c.x, c.z), c.clone())).collect();
    let inner: Vec<(i32, i32)> = installed
        .iter()
        .filter(|c| {
            (c.x - 1..=c.x + 1)
                .all(|x| (c.z - 1..=c.z + 1).all(|z| world_map.contains_key(&(x, z))))
        })
        .map(|c| (c.x, c.z))
        .collect();
    let assembly_pass = |map: &HashMap<(i32, i32), Arc<Installed>>, inner: &[(i32, i32)]| -> u64 {
        let mut sink = 0u64;
        for &(x, z) in inner {
            let region: [[Option<Arc<Installed>>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| map.get(&(x + dx as i32 - 1, z + dz as i32 - 1)).cloned())
            });
            let borrowed: [[Option<&Installed>; 3]; 3] =
                std::array::from_fn(|dz| std::array::from_fn(|dx| region[dz][dx].as_deref()));
            sink += borrowed.iter().flatten().filter(|c| c.is_some()).count() as u64;
            sink += borrowed[1][1].map_or(0, |c| c.sections.len() as u64);
        }
        sink
    };
    if inner.is_empty() {
        let v = serde_json::json!({"phase":"mesh_input_region_assembly_protocol_analogue","skipped":true,"skipped_reason":"no inner chunks with a full 3x3 neighbourhood in this fixture (--chunks too small or layout has no interior)"});
        if json {
            phases.push(v);
        } else {
            println!(
                "mesh_input_region_assembly_protocol_analogue        skipped (no inner chunks)"
            );
        }
    } else {
        let samples = time_phase(
            "mesh_input_assembly",
            inner.len() as f64,
            repeats,
            passes,
            || assembly_pass(&world_map, &inner),
        );
        record(
            "mesh_input_region_assembly_protocol_analogue",
            "inner_chunk",
            samples,
            &mut phases,
        );
    }

    // (e) true client Region/mesher and (f) async Streaming: skipped, see docs.
    let skipped = [
        (
            "client_region_and_mesher",
            "Region/borrow and Mesher live in horizon-client-render (mesher.rs:3583-3586, Mesher needs MeshTables/Assets); horizon-protocol cannot depend on that crate. chunk_load_bench.rs:166-173 shows the client assembly pattern this bench's protocol analogue mirrors.",
        ),
        (
            "async_streaming_update",
            "Streaming/WorkerContext/ChunkGenerator live in horizon-client-render (streaming.rs:64,891,1561); WorkerContext requires Arc<Assets>, Arc<RenderAssets>, Arc<MeshTables>, Arc<LightTables>, Arc<Biomes> (streaming.rs:1561-1572), so driving update() deterministically needs prepared resources plus the client-lib build this protocol bench avoids. chunk_load_bench.rs:112-152 shows the resource-bound setup.",
        ),
    ];
    for (name, reason) in skipped {
        let v = serde_json::json!({"phase": name, "skipped": true, "skipped_reason": reason});
        if json {
            phases.push(v);
        } else {
            println!("{name:<48} skipped: {reason}");
        }
    }

    if json {
        println!(
            "{}",
            serde_json::json!({
                "bench": "chunk_loading_wire_bench",
                "crate": "horizon-protocol",
                "seed": seed,
                "chunks": chunks,
                "sections_per_chunk": SECTIONS,
                "light_sections_per_chunk": LIGHT_SECTIONS,
                "repeats": repeats,
                "passes_per_repeat": passes,
                "wire_bytes_total": fx.wire_bytes,
                "wire_sha256": fx.wire_hash,
                "loaded_state_sha256": loaded,
                "hash_verified": true,
                "cpus": std::thread::available_parallelism().map_or(0, |c| c.get()),
                "phases": phases,
            })
        );
    } else {
        println!(
            "chunks={chunks} sections/chunk={SECTIONS} wire_bytes={} wire_sha256={} loaded_state_sha256={}",
            fx.wire_bytes, fx.wire_hash, loaded
        );
    }
}
