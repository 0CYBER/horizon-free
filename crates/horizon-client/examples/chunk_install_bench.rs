//! What a remote chunk install costs, on synthetic wire packets: the real
//! production decode (`ChunkFormat::column` -> `column_with_scratch` ->
//! `decode_light_into`/`copy_nibble_layer`, included unchanged from
//! `game/network/remote_chunks.rs` through `chunk_install_bench_game.rs`)
//! over fixed-seed columns with full sky+block light in every section.
//! Three fixture classes are timed separately: both layers varied
//! (`Light::Full`), uniform sky with varied block (`Light::Block`), and
//! varied sky with uniform block (`Light::Sky`). The latter two are the
//! production arms that copy a layer through `copy_nibble_layer`; the first
//! combines both layers instead.
//!
//!     cargo run --profile fast -p horizon-client-lib --bin chunk_install_bench --
//!         [--seed N] [--chunks N] [--repeats N] [--small] [--json [out.json]]
//!
//! Verification is untimed and independent of the production nibble reader:
//! the per-cell sky/block values are generated first, packed into wire
//! layers by an explicit even=low-nibble loop, and the installed sections'
//! `Light` values are unpacked back cell by cell (byte order, low nibble
//! first) and compared against them. A mismatch (or a decode error) exits
//! nonzero. Timing repeats the decode only and reports median/MAD.
extern crate horizon_client_lib as horizon_client;
// Test builds of this bench exclude the included production file: its own
// `#[cfg(test)]` tests need the full game harness (`with_client_game` &c.),
// which the bench deliberately does not recreate, and attributing them to
// this target would also claim daily rows this bench cannot run. The stub
// below only keeps `cargo test --bin` compiling; the bench binary is the
// supported way to run the measurement.
#[cfg(not(test))]
#[path = "chunk_install_bench_game.rs"]
mod game;
#[cfg(test)]
#[allow(dead_code)]
mod game {
    pub struct BenchFormat;

    impl BenchFormat {
        pub fn new(
            _dimension: &horizon_protocol::registry::DimensionType,
            _biome_map: Vec<u16>,
            _biome_bits: u8,
        ) -> Self {
            Self
        }

        pub fn decode(
            &self,
            _packet: &horizon_protocol::packets::play::LevelChunkWithLight,
        ) -> Result<horizon_client::chunk::Chunk, String> {
            Err("chunk_install_bench decode is not available in test builds".into())
        }
    }
}

use horizon_client::chunk::{Chunk, Light};
use horizon_protocol::{
    buf::set_bit,
    chunk::{ChunkData, LightData, Paletted, Section as Wire, Strategy as Wiring},
    packets::play,
    registry::DimensionType,
};
use std::{hint::black_box, time::Instant};

type Error = Box<dyn std::error::Error>;

const BIOME_MAP: [u16; 3] = [0, 7, 9];

/// Upper bounds for the explicit flags: both feed `Vec::with_capacity`
/// (packets / samples), so an absurd value must fail with a flag-naming
/// error instead of an allocation abort or capacity-overflow panic.
const MAX_CHUNKS: i32 = 1_024;
const MAX_REPEATS: usize = 10_000;

/// SplitMix64: the bench's only randomness, seeded per chunk so the expected
/// column of chunk `i` regenerates independently of build order.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

struct Expected {
    /// Block state per section per cell (wire order), all known ids.
    states: Vec<[u8; 4096]>,
    /// Mapped biome per section per quart cell.
    biomes: Vec<[u16; 64]>,
    /// Sky and block light nibbles per section per cell.
    sky: Vec<[u8; 4096]>,
    block: Vec<[u8; 4096]>,
}

/// Which production light arm a fixture class exercises.
#[derive(Clone, Copy)]
enum LightFixture {
    /// Varied sky and block: `Light::Full` via `combine_sky_and_block`.
    Full,
    /// Uniform sky, varied block: `Light::Block`, copying the block layer.
    UniformSky,
    /// Varied sky, uniform block: `Light::Sky`, copying the sky layer.
    UniformBlock,
}

impl LightFixture {
    const ALL: [Self; 3] = [Self::Full, Self::UniformSky, Self::UniformBlock];

    fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::UniformSky => "uniform_sky",
            Self::UniformBlock => "uniform_block",
        }
    }
}

/// One synthetic full-light chunk packet plus its ground truth.
fn synthetic(
    seed: u64,
    chunk_index: i32,
    sections: usize,
    fixture: LightFixture,
) -> (play::LevelChunkWithLight, Expected) {
    let mut rng = Rng(seed ^ u64::from(chunk_index as u32).wrapping_mul(0xD1B5_4D32_D192_ED03));
    let mut expected = Expected {
        states: Vec::with_capacity(sections),
        biomes: Vec::with_capacity(sections),
        sky: Vec::with_capacity(sections),
        block: Vec::with_capacity(sections),
    };
    let mut wire_sections = Vec::with_capacity(sections);
    // Light section b is column section b-1; present layers for column
    // sections 0..sections at b = 1..=sections, both kinds, every section.
    let mut sky_mask = Vec::new();
    let mut block_mask = Vec::new();
    let mut sky_layers = Vec::with_capacity(sections);
    let mut block_layers = Vec::with_capacity(sections);
    for s in 0..sections {
        let states: [u8; 4096] = std::array::from_fn(|_| (rng.next() % 6) as u8);
        // Keep at least two block/light values so no layer is uniform.
        let mut sky: [u8; 4096] = std::array::from_fn(|_| (rng.next() & 15) as u8);
        let mut block: [u8; 4096] = std::array::from_fn(|_| (rng.next() & 15) as u8);
        sky[0] = 1;
        sky[1] = 2;
        block[0] = 3;
        block[1] = 4;
        // Both layers stay present in every class; only uniformity differs,
        // which is what selects the production copy/combine arms.
        match fixture {
            LightFixture::Full => {}
            LightFixture::UniformSky => {
                let uniform = sky[0];
                sky.fill(uniform);
            }
            LightFixture::UniformBlock => {
                let uniform = block[0];
                block.fill(uniform);
            }
        }
        let wire_biome = (s % BIOME_MAP.len()) as i32;
        wire_sections.push(Wire {
            non_empty: states.iter().filter(|&&v| v != 0).count() as i16,
            fluids: 0,
            states: Paletted::from_values(
                &states.iter().map(|&v| i32::from(v)).collect::<Vec<_>>(),
                Wiring::Blocks,
                16,
            ),
            biomes: Paletted::from_values(&[wire_biome; 64], Wiring::Biomes, 2),
        });
        expected.states.push(states);
        expected.biomes.push([BIOME_MAP[wire_biome as usize]; 64]);
        expected.sky.push(sky);
        expected.block.push(block);
        // Explicit ordered packing: cell 2k in the low nibble, 2k+1 high.
        let pack = |cells: &[u8; 4096]| {
            let mut layer = vec![0u8; 2048];
            for (k, byte) in layer.iter_mut().enumerate() {
                *byte = cells[2 * k] | cells[2 * k + 1] << 4;
            }
            layer
        };
        set_bit(&mut sky_mask, s + 1);
        set_bit(&mut block_mask, s + 1);
        sky_layers.push(pack(&sky));
        block_layers.push(pack(&block));
    }
    let packet = play::LevelChunkWithLight {
        x: chunk_index,
        z: -3,
        chunk: ChunkData {
            heightmaps: Vec::new(),
            buffer: ChunkData::from_sections(&wire_sections),
            block_entities: Vec::new(),
        },
        light: LightData {
            sky_mask,
            block_mask,
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky: sky_layers,
            block: block_layers,
        },
    };
    (packet, expected)
}

fn row_nibble(row: u64, i: usize) -> u8 {
    ((row >> (4 * (i & 15))) & 15) as u8
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
}

/// Unpacks one installed section's light by the ordered byte/nibble rule,
/// without `Light::get`/`nibble`, and compares it to the generated cells.
fn check_light(section_light: &Light, sky: &[u8; 4096], block: &[u8; 4096]) -> Result<(), String> {
    let packed = |i: usize| -> u8 { (sky[i] << 4) | block[i] };
    match section_light {
        Light::Uniform(v) => {
            for i in 0..4096 {
                if *v != packed(i) {
                    return Err(format!(
                        "uniform light cell {i}: {v:#04x} != {:#04x}",
                        packed(i)
                    ));
                }
            }
        }
        Light::Sky(layer, uniform_block) => {
            for k in 0..2048 {
                let lo = row_nibble(layer.row(k >> 3), 2 * k);
                let hi = row_nibble(layer.row(k >> 3), 2 * k + 1);
                if lo != sky[2 * k] || hi != sky[2 * k + 1] {
                    return Err(format!("sky layer byte {k}: {lo}/{hi}"));
                }
                if *uniform_block != block[2 * k] || *uniform_block != block[2 * k + 1] {
                    return Err(format!("sky layer uniform block at byte {k}"));
                }
            }
        }
        Light::Block(layer, uniform_sky) => {
            for k in 0..2048 {
                let lo = row_nibble(layer.row(k >> 3), 2 * k);
                let hi = row_nibble(layer.row(k >> 3), 2 * k + 1);
                if lo != block[2 * k] || hi != block[2 * k + 1] {
                    return Err(format!("block layer byte {k}: {lo}/{hi}"));
                }
                if *uniform_sky != sky[2 * k] || *uniform_sky != sky[2 * k + 1] {
                    return Err(format!("block layer uniform sky at byte {k}"));
                }
            }
        }
        Light::Full(full) => {
            for i in 0..4096 {
                let actual = (row_nibble(full.sky.row(i >> 4), i) << 4)
                    | row_nibble(full.block.row(i >> 4), i);
                if actual != packed(i) {
                    return Err(format!(
                        "full light cell {i}: {:#04x} != {:#04x}",
                        actual,
                        packed(i)
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Folds one installed column into `hash` in section/cell order, using the
/// same independent unpacking as the oracle.
fn hash_column(hash: &mut u64, column: &Chunk) {
    fnv(hash, &column.x.to_le_bytes());
    fnv(hash, &column.z.to_le_bytes());
    for section in &column.sections {
        let mut states = [0u32; 4096];
        section.unpack(&mut states);
        for state in states {
            fnv(hash, &state.to_le_bytes());
        }
        for j in 0..64 {
            fnv(hash, &section.biomes.get(j).to_le_bytes());
        }
        // Packed light per cell, whatever variant production chose.
        match &section.light {
            Light::Uniform(v) => {
                for _ in 0..4096 {
                    fnv(hash, &[*v]);
                }
            }
            Light::Sky(layer, uniform_block) => {
                for i in 0..4096 {
                    let sky = row_nibble(layer.row(i >> 4), i);
                    fnv(hash, &[(sky << 4) | uniform_block]);
                }
            }
            Light::Block(layer, uniform_sky) => {
                for i in 0..4096 {
                    let block = row_nibble(layer.row(i >> 4), i);
                    fnv(hash, &[(uniform_sky << 4) | block]);
                }
            }
            Light::Full(full) => {
                for i in 0..4096 {
                    let sky = row_nibble(full.sky.row(i >> 4), i);
                    let block = row_nibble(full.block.row(i >> 4), i);
                    fnv(hash, &[(sky << 4) | block]);
                }
            }
        }
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    }
}

/// The default applies only when the flag is absent; an explicit value must
/// parse, otherwise the run reports the unintended configuration as an error.
fn flag<T>(args: &[String], name: &str, default: T) -> Result<T, Error>
where
    T: std::str::FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(default);
    };
    let value = args
        .get(i + 1)
        .ok_or_else(|| -> Error { format!("{name} needs a value").into() })?;
    value
        .parse()
        .map_err(|e| -> Error { format!("{name} {value:?}: {e}").into() })
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let seed: u64 = flag(&args, "--seed", 1234)?;
    let chunks: i32 = flag(&args, "--chunks", if small { 2 } else { 8 })?;
    let repeats: usize = flag(&args, "--repeats", if small { 3 } else { 5 })?;
    if chunks <= 0 {
        return Err("--chunks must be positive".into());
    }
    if repeats == 0 {
        return Err("--repeats must be positive".into());
    }
    if chunks > MAX_CHUNKS {
        return Err(format!("--chunks must be at most {MAX_CHUNKS}, got {chunks}").into());
    }
    if repeats > MAX_REPEATS {
        return Err(format!("--repeats must be at most {MAX_REPEATS}, got {repeats}").into());
    }
    let json_path = match args.iter().position(|a| a == "--json") {
        Some(i) => args
            .get(i + 1)
            .filter(|next| !next.starts_with("--"))
            .cloned(),
        None => None,
    };
    let json_stdout = args.iter().any(|a| a == "--json") && json_path.is_none();

    let dimension = DimensionType::vanilla("minecraft:overworld");
    let sections = dimension.sections();
    let format = game::BenchFormat::new(&dimension, BIOME_MAP.to_vec(), 2);

    struct FixtureRun {
        name: &'static str,
        wire_hash: u64,
        state_hash: u64,
        build_ms: f64,
        verify_ms: f64,
        samples_ms: Vec<f64>,
        median_ms: f64,
        mad_ms: f64,
        mean_ms: f64,
        min_ms: f64,
        per_chunk_us: f64,
    }
    let mut runs: Vec<FixtureRun> = Vec::with_capacity(LightFixture::ALL.len());
    let mut sink = 0u64;
    for fixture in LightFixture::ALL {
        // Build phase (untimed): deterministic packets and their wire hash.
        let build_start = Instant::now();
        let mut packets = Vec::with_capacity(chunks as usize);
        let mut wire_hash = 0xcbf2_9ce4_8422_2325u64;
        for i in 0..chunks {
            let (packet, _) = synthetic(seed, i, sections, fixture);
            fnv(&mut wire_hash, &packet.chunk.buffer);
            for layer in packet.light.sky.iter().chain(packet.light.block.iter()) {
                fnv(&mut wire_hash, layer);
            }
            packets.push(packet);
        }
        let build_ms = build_start.elapsed().as_secs_f64() * 1e3;

        // Verify phase (untimed): decode each packet once and compare the whole
        // installed column against regenerated ground truth.
        let verify_start = Instant::now();
        let mut state_hash = 0xcbf2_9ce4_8422_2325u64;
        for (i, packet) in packets.iter().enumerate() {
            let column = format
                .decode(packet)
                .map_err(|e| format!("{} chunk {i}: decode failed: {e}", fixture.name()))?;
            let (_, expected) = synthetic(seed, i as i32, sections, fixture);
            if column.sections.len() != sections {
                return Err(format!(
                    "chunk {i}: {} sections, want {sections}",
                    column.sections.len()
                )
                .into());
            }
            for (s, section) in column.sections.iter().enumerate() {
                let mut states = [0u32; 4096];
                section.unpack(&mut states);
                for (cell, &state) in states.iter().enumerate() {
                    if state != u32::from(expected.states[s][cell]) {
                        return Err(format!(
                            "chunk {i} section {s} cell {cell}: block {state} != {}",
                            expected.states[s][cell]
                        )
                        .into());
                    }
                }
                for j in 0..64 {
                    if section.biomes.get(j) != u32::from(expected.biomes[s][j]) {
                        return Err(format!("chunk {i} section {s} biome {j}").into());
                    }
                }
                // The fixture class must land on its production arm: `Block`/`Sky`
                // are only built by the `copy_nibble_layer` arms, `Full` only by
                // combining both layers.
                let variant_ok = match fixture {
                    LightFixture::Full => matches!(section.light, Light::Full(_)),
                    LightFixture::UniformSky => matches!(section.light, Light::Block(_, _)),
                    LightFixture::UniformBlock => matches!(section.light, Light::Sky(_, _)),
                };
                if !variant_ok {
                    let got = match &section.light {
                        Light::Uniform(_) => "Uniform",
                        Light::Sky(_, _) => "Sky",
                        Light::Block(_, _) => "Block",
                        Light::Full(_) => "Full",
                    };
                    let want = match fixture {
                        LightFixture::Full => "Full",
                        LightFixture::UniformSky => "Block",
                        LightFixture::UniformBlock => "Sky",
                    };
                    return Err(format!(
                        "{} chunk {i} section {s}: light variant {got}, want {want}",
                        fixture.name()
                    )
                    .into());
                }
                check_light(&section.light, &expected.sky[s], &expected.block[s])
                    .map_err(|e| format!("{} chunk {i} section {s}: {e}", fixture.name()))?;
            }
            hash_column(&mut state_hash, &column);
            black_box(column);
        }
        let verify_ms = verify_start.elapsed().as_secs_f64() * 1e3;

        // Install phase (timed): the real decode, repeated; nothing else runs.
        let mut samples_ms = Vec::with_capacity(repeats);
        for _ in 0..repeats {
            let start = Instant::now();
            for packet in &packets {
                let column = format.decode(black_box(packet)).expect("verified above");
                sink = sink.wrapping_add(
                    u64::from(column.x as u32)
                        ^ u64::from(column.sections.len() as u32) << 32
                        ^ u64::from(column.lit),
                );
                black_box(column);
            }
            samples_ms.push(start.elapsed().as_secs_f64() * 1e3);
        }
        let mut sorted = samples_ms.clone();
        let median_ms = median(&mut sorted);
        let mut deviations: Vec<f64> = samples_ms.iter().map(|v| (v - median_ms).abs()).collect();
        let mad_ms = median(&mut deviations);
        let mean_ms = samples_ms.iter().sum::<f64>() / samples_ms.len() as f64;
        let min_ms = samples_ms.iter().copied().fold(f64::INFINITY, f64::min);
        let per_chunk_us = median_ms * 1e3 / f64::from(chunks);
        runs.push(FixtureRun {
            name: fixture.name(),
            wire_hash,
            state_hash,
            build_ms,
            verify_ms,
            samples_ms,
            median_ms,
            mad_ms,
            mean_ms,
            min_ms,
            per_chunk_us,
        });
    }
    black_box(sink);
    // The first class is `Full`; the top-level report fields mirror it so
    // existing default-fixture hashes and comparisons stay stable.
    let (wire_hash, state_hash, build_ms, verify_ms) = {
        let full = &runs[0];
        (
            full.wire_hash,
            full.state_hash,
            full.build_ms,
            full.verify_ms,
        )
    };

    let mut fixtures = serde_json::Map::new();
    for run in &runs {
        fixtures.insert(
            run.name.to_string(),
            serde_json::json!({
                "wire_hash": format!("{:016x}", run.wire_hash),
                "state_hash": format!("{:016x}", run.state_hash),
                "build_ms": run.build_ms,
                "verify_ms": run.verify_ms,
                "install": {
                    "median_ms": run.median_ms,
                    "mad_ms": run.mad_ms,
                    "mean_ms": run.mean_ms,
                    "min_ms": run.min_ms,
                    "per_chunk_us": run.per_chunk_us,
                    "samples_ms": run.samples_ms,
                },
            }),
        );
    }
    let report = serde_json::json!({
        "bench": "chunk_install_bench",
        "seed": seed,
        "chunks": chunks,
        "repeats": repeats,
        "small": small,
        "sections_per_chunk": sections,
        "wire_hash": format!("{wire_hash:016x}"),
        "state_hash": format!("{state_hash:016x}"),
        "oracle": "pass",
        "build_ms": build_ms,
        "verify_ms": verify_ms,
        "install": {
            "median_ms": runs[0].median_ms,
            "mad_ms": runs[0].mad_ms,
            "mean_ms": runs[0].mean_ms,
            "min_ms": runs[0].min_ms,
            "per_chunk_us": runs[0].per_chunk_us,
            "samples_ms": runs[0].samples_ms,
        },
        "fixtures": serde_json::Value::Object(fixtures),
    });
    // Diagnostics never touch stdout in no-path --json mode: there stdout is
    // the JSON document and nothing else.
    let diag = |msg: String| {
        if json_stdout {
            eprintln!("{msg}");
        } else {
            println!("{msg}");
        }
    };
    diag(format!(
        "chunk_install_bench seed={seed} chunks={chunks} repeats={repeats} sections/chunk={sections}"
    ));
    for run in &runs {
        diag(format!(
            "fixture={} wire_hash={:016x} state_hash={:016x} oracle=pass",
            run.name, run.wire_hash, run.state_hash
        ));
        diag(format!(
            "  build={:.3}ms verify={:.3}ms",
            run.build_ms, run.verify_ms
        ));
        diag(format!(
            "  install median={:.3}ms mad={:.3}ms mean={:.3}ms min={:.3}ms per_chunk={:.3}us",
            run.median_ms, run.mad_ms, run.mean_ms, run.min_ms, run.per_chunk_us
        ));
    }
    if let Some(path) = &json_path {
        std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
        diag(format!("json={path}"));
    }
    if json_stdout {
        println!("{}", serde_json::to_string_pretty(&report)?);
    }
    Ok(())
}
