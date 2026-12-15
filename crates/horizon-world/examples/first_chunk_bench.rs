//! Cold world-join cost to the first spawn chunks: the in-process
//! composition a freshly created level runs before its spawn chunk can be
//! sent, on one worker, with a content hash as the oracle.
//!
//!     cargo run --release -p horizon-world --example first_chunk_bench -- \
//!         <client resource dir> [--seed 1234] [--radius 2] [--repeat 1] \
//!         [--dimension minecraft:overworld] [--json]
//!
//! The fixed column set is the `(2*radius+1)^2` chunks around the origin
//! chunk (0, 0) -- default radius 2, so the 5x5 ring -2..=2 in both axes
//! (25 columns, seed 1234 unless `--seed` says otherwise). A join's player
//! ticket box is far wider (view/simulation distance), but this innermost
//! ring is the deterministic cold-start instrument: it is the first set of
//! columns whose generation must finish for the spawn chunk, and its inner
//! 3x3 centres are exactly the chunks that can complete decoration, each
//! with the full 3x3 region the game's Decorate job assembles around it
//! (`VanillaTerrain::decorate`). Generation runs sequentially, row-major
//! (z then x), on a single fresh worker per repeat: first-chunk latency,
//! not pool throughput. Pool throughput at arbitrary centres is
//! `chunkgen_bench`'s job, and client streaming (generate + light + mesh
//! around an explored point) is `chunk_load_bench`'s in horizon-client.
//!
//! Per repeat, timed in order:
//!   1. creation -- block registry from `facts.json`, the `GeneratorData`
//!      worldgen bundle, and the seed-bound `OverworldGenerator`;
//!   2. proto -- `GeneratorWorker::generate_proto` for every column
//!      (BIOMES through TERRAIN, structures and carvers included; the
//!      worker's cumulative stage timings are reported alongside);
//!   3. decorate -- `GeneratorWorker::decorate` for the inner 3x3 centres,
//!      each with its 3x3 neighbourhood (FEATURES), in row-major order;
//!   4. encode -- `BlockSection::to_nbt` for every section of every column
//!      (the disk palette form), counting palette entries and packed words.
//!
//! Then, untimed apart from its own `hash_ms`, a contents hash is computed
//! per column over block states, section palette bits, quart biomes,
//! heightmaps, postprocessing, block entities, entities and structure
//! starts, and folded in column order into the overall hash: identical
//! hash means identical resulting chunk contents. `--repeat N` rebuilds
//! the generator and regenerates everything N times in-process and exits
//! non-zero if the hashes differ. (`--repeat` repeats share the OS page
//! cache and any on-disk registry/bundle snapshots, so repeat 0 is the
//! coldest; the point of repeating is the hash check and the spread.)
//!
//! Not covered, because none of it is reachable from a horizon-world
//! example (it lives in horizon-client / the integrated server):
//! FULL-chunk promotion and final column conversion (including mods'
//! chunk shaping), the LIGHT status and the client light jobs, meshing,
//! the wire chunk packet's palette bit-packing (the palette NBT timed
//! here is the disk form, not the network form), region-file saving, mob
//! spawning/finalisation, and ticket selection / worker-pool scheduling.
//! Vanilla-only: no data packs, no content mods.
use horizon_core::{nbt::Tag, position::ChunkPos};
use horizon_world::{
    DATA_VERSION,
    heightmap::HeightmapType,
    registry::BlockRegistry,
    worldgen::generator::{
        DecorateStats, GeneratorData, OverworldGenerator, ProtoChunk, StageTimings,
    },
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error + Send + Sync>;

fn tag(v: &Value) -> Tag {
    match v {
        Value::String(s) => Tag::String(s.as_str().into()),
        Value::Number(n) => Tag::Int(n.as_i64().unwrap() as i32),
        Value::Array(a) => Tag::List(a.iter().map(tag).collect()),
        Value::Object(o) => {
            Tag::Compound(o.iter().map(|(k, v)| (k.as_str().into(), tag(v))).collect())
        }
        _ => panic!("invalid registry metadata"),
    }
}

/// The block registry from `<resources>/facts.json`, as `chunkgen_bench`
/// builds it (leaked: `GeneratorData::load` takes a `&'static` registry).
fn registry(resources: &Path) -> Result<&'static BlockRegistry, Error> {
    let facts: Value = serde_json::from_str(&fs::read_to_string(resources.join("facts.json"))?)?;
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        (
            "states",
            Tag::List(
                facts["states"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| tag(&v[4]))
                    .collect(),
            ),
        ),
        ("defaults", tag(&facts["defaults"])),
    ]))?;
    Ok(Box::leak(Box::new(registry)))
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

struct Run {
    registry_ms: f64,
    generator_data_ms: f64,
    generator_create_ms: f64,
    creation_ms: f64,
    proto_ms: f64,
    stage: StageTimings,
    decorate_ms: f64,
    decorate_stats: DecorateStats,
    encode_ms: f64,
    sections_encoded: usize,
    palette_entries: usize,
    packed_words: usize,
    hash_ms: f64,
    total_ms: f64,
    columns: usize,
    decorated: usize,
    hash: u64,
    column_hashes: Vec<((i32, i32), u64)>,
}

fn index(width: i32, cx: i32, cz: i32, radius: i32) -> usize {
    ((cz + radius) * width + (cx + radius)) as usize
}

/// One chunk's contents hash: block states and palette bits per section,
/// quart biomes, heightmaps, postprocessing, block entities (as network
/// NBT bytes), entities and structure starts.
fn column_hash(chunk: &ProtoChunk) -> Result<u64, Error> {
    let mut h = std::hash::DefaultHasher::new();
    let pos = chunk.position();
    (pos.x, pos.z, chunk.is_decorated()).hash(&mut h);
    let terrain = &chunk.terrain;
    let sections = (terrain.height() / 16) as usize;
    for section in 0..sections {
        let data = terrain.section(section).ok_or("missing section")?;
        data.bits().hash(&mut h);
        for i in 0..4096 {
            data.get(i)?.0.hash(&mut h);
        }
    }
    let (x0, z0, min_y) = (pos.x * 16, pos.z * 16, terrain.min_y());
    let quart_y = terrain.height() / 4;
    for qy in 0..quart_y {
        for qz in 0..4 {
            for qx in 0..4 {
                chunk
                    .biome_id_at(x0 + qx * 4, min_y + qy * 4, z0 + qz * 4)
                    .0
                    .hash(&mut h);
            }
        }
    }
    for kind in HeightmapType::ALL {
        match terrain.heightmap(kind) {
            Some(map) => {
                1u8.hash(&mut h);
                map.raw_data().hash(&mut h);
            }
            None => 0u8.hash(&mut h),
        }
    }
    terrain.postprocessing().hash(&mut h);
    chunk.block_entities.len().hash(&mut h);
    for (at, nbt) in &chunk.block_entities {
        at.hash(&mut h);
        let bytes =
            horizon_core::nbt::write_network(&Tag::Compound(nbt.clone()), Default::default())?;
        (bytes.len() as u64).hash(&mut h);
        bytes.hash(&mut h);
    }
    chunk.entities.len().hash(&mut h);
    for entity in &chunk.entities {
        let bytes =
            horizon_core::nbt::write_network(&Tag::Compound(entity.clone()), Default::default())?;
        (bytes.len() as u64).hash(&mut h);
        bytes.hash(&mut h);
    }
    for (name, start, min, max) in chunk.structures() {
        name.hash(&mut h);
        (start.x, start.z, min, max).hash(&mut h);
    }
    Ok(h.finish())
}

/// One cold join: fresh registry, bundle, seed-bound generator and worker,
/// then proto-generate the ring, decorate its inner centres, encode every
/// section to palette NBT and hash the finished contents.
fn run_once(resources: &Path, seed: i64, radius: i32, dimension: &str) -> Result<Run, Error> {
    let width = 2 * radius + 1;
    let columns = (width * width) as usize;

    let creation = Instant::now();
    let t = Instant::now();
    let registry = registry(resources)?;
    let registry_ms = ms(t.elapsed());
    let t = Instant::now();
    let data = GeneratorData::load(&resources.join("worldgen"), registry)?;
    let generator_data_ms = ms(t.elapsed());
    let t = Instant::now();
    let generator = OverworldGenerator::for_dimension(data, seed, "minecraft:normal", dimension)?;
    let generator_create_ms = ms(t.elapsed());
    let creation_ms = ms(creation.elapsed());
    let mut worker = generator.worker();

    let t = Instant::now();
    let mut chunks: Vec<Option<ProtoChunk>> = Vec::with_capacity(columns);
    for cz in -radius..=radius {
        for cx in -radius..=radius {
            chunks.push(Some(worker.generate_proto(ChunkPos::new(cx, cz))?));
        }
    }
    let proto_ms = ms(t.elapsed());
    let stage = worker.stage_timings();
    std::hint::black_box(&chunks);

    let t = Instant::now();
    let mut decorate_stats = DecorateStats::default();
    let mut decorated = 0usize;
    let inner = radius - 1;
    for cz in -inner..=inner {
        for cx in -inner..=inner {
            let mut region: Vec<ProtoChunk> = Vec::with_capacity(9);
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let slot = &mut chunks[index(width, cx + dx, cz + dz, radius)];
                    region.push(slot.take().ok_or("missing decoration neighbour")?);
                }
            }
            let mut region: [ProtoChunk; 9] =
                region.try_into().map_err(|_| "decoration region size")?;
            let stats = worker.decorate(&mut region)?;
            decorate_stats.placed += stats.placed;
            decorate_stats.unsupported += stats.unsupported;
            decorate_stats.failed += stats.failed;
            decorate_stats.skipped.extend(stats.skipped);
            decorated += 1;
            for (i, chunk) in region.into_iter().enumerate() {
                let (dx, dz) = (i as i32 % 3 - 1, i as i32 / 3 - 1);
                chunks[index(width, cx + dx, cz + dz, radius)] = Some(chunk);
            }
        }
    }
    let decorate_ms = ms(t.elapsed());
    std::hint::black_box(&chunks);

    let t = Instant::now();
    let (mut sections_encoded, mut palette_entries, mut packed_words) = (0usize, 0usize, 0usize);
    for chunk in chunks.iter().flatten() {
        let terrain = &chunk.terrain;
        for section in 0..(terrain.height() / 16) as usize {
            let data = terrain.section(section).ok_or("missing section")?;
            let encoded = data.to_nbt()?;
            sections_encoded += 1;
            if let Some(Tag::List(palette)) = encoded.get("palette") {
                palette_entries += palette.len();
            }
            if let Some(Tag::LongArray(words)) = encoded.get("data") {
                packed_words += words.len();
            }
            std::hint::black_box(&encoded);
        }
    }
    let encode_ms = ms(t.elapsed());

    let t = Instant::now();
    let mut overall = std::hash::DefaultHasher::new();
    let mut column_hashes = Vec::with_capacity(columns);
    for chunk in chunks.iter().flatten() {
        let hash = column_hash(chunk)?;
        (chunk.position().x, chunk.position().z, hash).hash(&mut overall);
        column_hashes.push(((chunk.position().x, chunk.position().z), hash));
    }
    let hash = overall.finish();
    let hash_ms = ms(t.elapsed());
    std::hint::black_box(hash);

    Ok(Run {
        registry_ms,
        generator_data_ms,
        generator_create_ms,
        creation_ms,
        proto_ms,
        stage,
        decorate_ms,
        decorate_stats,
        encode_ms,
        sections_encoded,
        palette_entries,
        packed_words,
        hash_ms,
        total_ms: creation_ms + proto_ms + decorate_ms + encode_ms,
        columns,
        decorated,
        hash,
        column_hashes,
    })
}

fn main() -> Result<(), Error> {
    let usage =
        "usage: first_chunk_bench <resources> [--seed 1234] [--radius 2] [--repeat 1] [--json]";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut resources: Option<PathBuf> = None;
    let mut seed: i64 = 1234;
    let mut radius: i32 = 2;
    let mut repeat: usize = 1;
    let mut dimension: String = "minecraft:overworld".to_owned();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--seed" | "--radius" | "--repeat" | "--dimension" => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("{arg} needs a value\n{usage}"))?;
                match arg.as_str() {
                    "--seed" => {
                        seed = value
                            .parse()
                            .map_err(|_| format!("invalid --seed value {value:?}"))?
                    }
                    "--radius" => {
                        radius = value
                            .parse()
                            .map_err(|_| format!("invalid --radius value {value:?}"))?
                    }
                    "--repeat" => {
                        repeat = value
                            .parse()
                            .map_err(|_| format!("invalid --repeat value {value:?}"))?
                    }
                    _ => dimension = value.clone(),
                }
            }
            "--json" => {}
            _ if arg.starts_with("--") => return Err(format!("unknown argument {arg}").into()),
            _ => {
                if resources.is_some() {
                    return Err(format!("unexpected argument {arg:?}\n{usage}").into());
                }
                resources = Some(PathBuf::from(arg));
            }
        }
    }
    let resources = resources.ok_or(usage)?;
    if radius < 1 {
        return Err("--radius must be at least 1".into());
    }
    if repeat < 1 {
        return Err("--repeat must be at least 1".into());
    }
    let dimension = if dimension.contains(':') {
        dimension
    } else {
        format!("minecraft:{dimension}")
    };
    let json = args.iter().any(|a| a == "--json");

    let mut runs = Vec::with_capacity(repeat);
    for _ in 0..repeat {
        runs.push(run_once(&resources, seed, radius, &dimension)?);
    }
    let hashes_match = runs.windows(2).all(|w| w[0].hash == w[1].hash);
    let columns_per_s = |run: &Run| run.columns as f64 / (run.total_ms / 1000.).max(1e-9);

    if json {
        let repeats: Vec<Value> = runs
            .iter()
            .enumerate()
            .map(|(i, run)| {
                let column_hashes: BTreeMap<String, String> = run
                    .column_hashes
                    .iter()
                    .map(|((x, z), hash)| (format!("{x},{z}"), format!("{hash:016x}")))
                    .collect();
                serde_json::json!({
                    "repeat": i,
                    "registry_ms": run.registry_ms,
                    "generator_data_ms": run.generator_data_ms,
                    "generator_create_ms": run.generator_create_ms,
                    "creation_ms": run.creation_ms,
                    "proto_ms": run.proto_ms,
                    "proto_stage_ms": {
                        "biomes": ms(run.stage.biomes),
                        "noise": ms(run.stage.noise),
                        "surface": ms(run.stage.surface),
                        "structures": ms(run.stage.structures),
                        "carvers": ms(run.stage.carvers),
                    },
                    "decorate_ms": run.decorate_ms,
                    "decorate": {
                        "placed": run.decorate_stats.placed,
                        "unsupported": run.decorate_stats.unsupported,
                        "failed": run.decorate_stats.failed,
                    },
                    "encode_ms": run.encode_ms,
                    "encode": {
                        "sections": run.sections_encoded,
                        "palette_entries": run.palette_entries,
                        "packed_words": run.packed_words,
                    },
                    "hash_ms": run.hash_ms,
                    "total_ms": run.total_ms,
                    "columns_per_s": columns_per_s(run),
                    "hash": format!("{:016x}", run.hash),
                    "column_hashes": column_hashes,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "bench": "first_chunk_bench",
                "seed": seed,
                "radius": radius,
                "dimension": dimension,
                "columns": runs[0].columns,
                "decorated": runs[0].decorated,
                "hashes_match": hashes_match,
                "hash": format!("{:016x}", runs[0].hash),
                "repeats": repeats,
            })
        );
    } else {
        for (i, run) in runs.iter().enumerate() {
            println!("repeat={i}");
            println!("seed={seed} radius={radius} dimension={dimension}");
            println!("columns={} decorated={}", run.columns, run.decorated);
            println!(
                "registry_ms={:.3} generator_data_ms={:.3} generator_create_ms={:.3} creation_ms={:.3}",
                run.registry_ms, run.generator_data_ms, run.generator_create_ms, run.creation_ms
            );
            println!(
                "proto_ms={:.3} biomes_ms={:.3} noise_ms={:.3} surface_ms={:.3} structures_ms={:.3} carvers_ms={:.3}",
                run.proto_ms,
                ms(run.stage.biomes),
                ms(run.stage.noise),
                ms(run.stage.surface),
                ms(run.stage.structures),
                ms(run.stage.carvers)
            );
            println!(
                "decorate_ms={:.3} placed={} unsupported={} failed={}",
                run.decorate_ms,
                run.decorate_stats.placed,
                run.decorate_stats.unsupported,
                run.decorate_stats.failed
            );
            println!(
                "encode_ms={:.3} sections={} palette_entries={} packed_words={}",
                run.encode_ms, run.sections_encoded, run.palette_entries, run.packed_words
            );
            println!(
                "hash_ms={:.3} total_ms={:.3} columns_per_s={:.2}",
                run.hash_ms,
                run.total_ms,
                columns_per_s(run)
            );
            println!("hash={:016x}", run.hash);
        }
        println!("hashes_match={hashes_match}");
    }
    if !hashes_match {
        eprintln!("first_chunk_bench: hashes differ across repeats");
        std::process::exit(1);
    }
    Ok(())
}
