//! Synthetic village/storage save batches, using the production snapshot and
//! full chunk NBT encoder:
//!
//!     cargo run --profile fast -p horizon-client-lib --example save_batch_bench
//!     cargo run --release -p horizon-client-lib --example save_batch_bench -- --json
//!     cargo run --profile fast -p horizon-client-lib --example save_batch_bench -- --small --json --split
//!
//! Add `-- --nbt` to also time serialization, or `-- --split [--density N]` to
//! time the encode, write, read and decode stages of one batch apart. Exact NBT
//! equality is always validated. No GPU, compression or disk I/O timed.
//!
//! `--chunks N` (default 256) sizes the fixture and `--rounds N` the timing
//! samples per phase (defaults: 21 snapshot samples, 15 split passes).
//! `--small` (8 chunks, 3 snapshot samples at 1 rep, 1 split pass) is sized
//! for valgrind/callgrind, and still honours explicit `--chunks`/`--rounds`.
//! `--seed N` overrides the fixed default seed; the seed offsets the fixture's
//! `InhabitedTime` (the default seed offsets it by 0), so inputs are
//! deterministic at any seed. `--json` emits one JSON document instead of the
//! CSV/report: per-phase ns/chunk and ns/entity medians with spread, chunk and
//! entity counts, seed, and output hashes. The encoded bytes and the
//! re-encoded decoded state are hashed over 3 independent passes; a mismatch
//! exits non-zero (hashes go to stderr in the text/CSV modes).
extern crate horizon_client_lib as horizon_client;
use horizon_client::{
    biome::Biomes,
    chunk::{Chunk, block_strategy},
    containers::BlockEntity,
    items::ItemStack,
    save::{self, ChunkExtras},
};
use horizon_core::paletted::PalettedContainer;
use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    hint::black_box,
    sync::Arc,
    time::Instant,
};

/// FNV-1a hasher for the fixture maps: `chunks_with_block_entities` retains
/// map iteration order, so the default random hasher would make the encoded
/// block-entity order (and the output hash) differ between processes. A
/// fixed hasher keeps the fixture byte-identical across runs; the production
/// snapshot path is hasher-generic.
#[derive(Default)]
struct FnvHasher(u64);
impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        if self.0 == 0 {
            self.0 = 0xcbf2_9ce4_8422_2325;
        }
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}
use {
    horizon_core::{
        nbt,
        nbt::{Limits, Tag},
    },
    horizon_world::{DATA_VERSION, registry::BlockRegistry},
};

type Entities = HashMap<(i32, i32, i32), BlockEntity, BuildHasherDefault<FnvHasher>>;
type Names = HashMap<(i32, i32, i32), Tag, BuildHasherDefault<FnvHasher>>;
const DEFAULT_SEED: u64 = 42_000;
const HASH_REPEATS: usize = 3;
const SPLIT_ROUNDS: usize = 15;
const CSV_SAMPLES: usize = 21;
const BLOCKS: [&str; 5] = [
    "minecraft:air",
    "minecraft:stone",
    "minecraft:chest",
    "minecraft:furnace",
    "minecraft:oak_sign",
];

// The pre-change with_entities path, with the same Chunk clone and outputs.
fn baseline(chunks: &[Arc<Chunk>], entities: &Entities, names: &Names) -> Vec<Chunk> {
    chunks
        .iter()
        .map(|chunk| {
            let mut c = (**chunk).clone();
            c.block_entities = entities
                .iter()
                .filter(|(p, _)| p.0 >> 4 == c.x && p.2 >> 4 == c.z)
                .map(|(p, e)| (*p, e.clone()))
                .collect();
            c.block_names = names
                .iter()
                .filter(|(p, _)| p.0 >> 4 == c.x && p.2 >> 4 == c.z)
                .map(|(p, n)| (*p, n.clone()))
                .collect();
            c
        })
        .collect()
}

fn fixture(per_chunk: usize, count: usize, seed: u64) -> (Vec<Arc<Chunk>>, Entities, Names) {
    let mut chunks = Vec::new();
    let mut entities = Entities::default();
    let mut names = Names::default();
    let stack = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:stone".into(),
        count: 64,
        damage: 0,
        extra: horizon_client::item_data::decode_components(Some(&Tag::compound([(
            "minecraft:custom_data",
            Tag::compound([("fixture", Tag::String("save batch".into()))]),
        )])))
        .1,
    };
    let mut template = Chunk::empty(0, 0);
    for s in &mut template.sections[..8] {
        Arc::make_mut(s).blocks = PalettedContainer::new(block_strategy(), 1);
    }
    for i in 0..count {
        let x = i as i32 % 16 - 8;
        let z = i as i32 / 16 - 8;
        let mut c = template.clone();
        c.x = x;
        c.z = z;
        let mut extras = ChunkExtras::default();
        extras.root.insert(
            "InhabitedTime".into(),
            Tag::Long(12000 + (seed % 1000) as i64),
        );
        for j in 0..per_chunk {
            let p = (
                x * 16 + (j % 16) as i32,
                64 + (j / 256) as i32,
                z * 16 + ((j / 16) % 16) as i32,
            );
            let (block, mut e) = match j % 4 {
                0 => (4, BlockEntity::for_block(BLOCKS[4]).unwrap()),
                1 => (3, BlockEntity::for_block(BLOCKS[3]).unwrap()),
                _ => (2, BlockEntity::Chest(vec![Some(stack.clone()); 27])),
            };
            if let BlockEntity::Furnace(f) = &mut e {
                f.items[0] = Some(stack.clone());
                f.lit_remaining = 120;
                f.cooking_timer = 45;
            }
            if let BlockEntity::Sign(s) = &mut e {
                s.front.lines[0] = "Village storage".into();
            }
            c.set(p.0 & 15, p.1, p.2 & 15, block);
            if j % 4 == 2 {
                names.insert(
                    p,
                    Tag::String(format!("Storage {x},{z}/{j}").as_str().into()),
                );
            }
            // Exercise the existing NBT overlay and saved list order as well.
            if j % 8 == 2 {
                let mut raw = save::block_entity_encode::encode(p, &e, BLOCKS[block as usize]);
                if let Tag::Compound(map) = &mut raw {
                    map.insert(
                        "LootTable".into(),
                        Tag::String("minecraft:chests/simple_dungeon".into()),
                    );
                }
                extras.block_entity_sources.push((p, raw));
            }
            extras.block_entity_order.push(p);
            entities.insert(p, e);
        }
        // An unmodelled block entity, retained from the original chunk.
        extras.block_entities.push(Tag::compound([
            ("id", Tag::String("minecraft:end_gateway".into())),
            ("x", Tag::Int(x * 16)),
            ("y", Tag::Int(80)),
            ("z", Tag::Int(z * 16)),
            ("Age", Tag::Long(200)),
        ]));
        c.saved = Some(Arc::new(extras));
        chunks.push(Arc::new(c));
    }
    (chunks, entities, names)
}

fn encoding_fixture() -> horizon_client::Result<(BlockRegistry, Biomes)> {
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        (
            "states",
            Tag::List(BLOCKS.iter().map(|n| Tag::String((*n).into())).collect()),
        ),
        (
            "defaults",
            Tag::compound(
                BLOCKS
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (*n, Tag::Int(i as i32))),
            ),
        ),
    ]))?;
    let temp = std::env::temp_dir().join(format!("horizon-save-batch-{}", std::process::id()));
    let result = (|| {
        let textures = temp.join("assets/minecraft/textures/colormap");
        let biomes = temp.join("data/minecraft/worldgen/biome");
        std::fs::create_dir_all(&textures)?;
        std::fs::create_dir_all(&biomes)?;
        for name in ["grass", "foliage", "dry_foliage"] {
            let mut encoder = png::Encoder::new(
                std::fs::File::create(textures.join(format!("{name}.png")))?,
                1,
                1,
            );
            encoder.set_color(png::ColorType::Rgb);
            encoder.write_header()?.write_image_data(&[0, 128, 0])?;
        }
        std::fs::write(biomes.join("plains.json"), b"{}")?;
        Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
            temp.to_path_buf(),
        ))
    })();
    std::fs::remove_dir_all(&temp)?;
    Ok((registry, result?))
}

/// Entities a snapshot batch serializes: modelled block entities plus the
/// unmodelled ones retained in `saved` (the fixture's per-chunk gateway),
/// which `encode` writes out too. This is the one counting definition for
/// both the split phases and the CSV-mode JSON counts.
fn snapshot_entities(chunks: &[Chunk]) -> usize {
    chunks
        .iter()
        .map(|c| c.block_entities.len() + c.saved.as_ref().map_or(0, |e| e.block_entities.len()))
        .sum()
}

fn serialize(chunks: &[Chunk], registry: &BlockRegistry, biomes: &Biomes) -> Vec<Vec<u8>> {
    chunks
        .iter()
        .map(|c| nbt::write_named(&save::encode(c, registry, biomes), Limits::default()).unwrap())
        .collect()
}

/// FNV-1a digest over lengths and bytes: deterministic across runs and
/// processes, no dependency. Printed as 16 hex digits.
struct Digest(u64);
impl Digest {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn len_prefixed(&mut self, b: &[u8]) {
        self.bytes(&(b.len() as u64).to_le_bytes());
        self.bytes(b);
    }
    fn count(&mut self, n: usize) {
        self.bytes(&(n as u64).to_le_bytes());
    }
    fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }
}

/// One timed phase as ns/chunk samples over its own batch, for `--json`:
/// `chunks`/`entities` are that phase's batch shape, so ns/entity is exact
/// per phase rather than a fixture-wide ratio.
struct PhaseStat {
    name: String,
    samples_ns: Vec<f64>,
    chunks: usize,
    entities: usize,
}

fn stats(samples: &[f64]) -> (f64, f64, f64) {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    (sorted[mid], sorted[0], sorted[sorted.len() - 1])
}

fn median(samples: &[f64]) -> f64 {
    stats(samples).0
}

fn phase_json(phase: &PhaseStat) -> String {
    let (median, min, max) = stats(&phase.samples_ns);
    let per_entity = if phase.entities > 0 {
        format!(
            "{:.1}",
            median * phase.chunks as f64 / phase.entities as f64
        )
    } else {
        "null".to_string()
    };
    format!(
        "{{\"phase\":\"{}\",\"chunks\":{},\"entities\":{},\"ns_per_chunk\":{{\"median\":{median:.1},\"min\":{min:.1},\"max\":{max:.1}}},\"ns_per_entity\":{per_entity},\"samples\":{}}}",
        phase.name.replace('\\', "\\\\").replace('"', "\\\""),
        phase.chunks,
        phase.entities,
        phase.samples_ns.len()
    )
}

#[allow(clippy::too_many_arguments)]
fn print_json(
    phases: &[PhaseStat],
    mode: &str,
    seed: u64,
    small: bool,
    chunks: usize,
    entities: usize,
    rounds: usize,
    output_hash: &str,
    encoded_hash: &str,
    decoded_hash: &str,
    bytes: usize,
) {
    let body: Vec<String> = phases.iter().map(phase_json).collect();
    println!(
        "{{\"bench\":\"save_batch_bench\",\"mode\":\"{mode}\",\"seed\":{seed},\"small\":{small},\"chunks\":{chunks},\"entities\":{entities},\"rounds\":{rounds},\"hash_repeats\":{HASH_REPEATS},\"output_hash\":\"{output_hash}\",\"encoded_hash\":\"{encoded_hash}\",\"decoded_hash\":\"{decoded_hash}\",\"bytes\":{bytes},\"phases\":[{}]}}",
        body.join(",")
    );
}

/// The value after `name`, `None` when the flag is absent; a flag with no
/// value (the next argument another flag) or one that doesn't parse is an
/// error, not the default.
fn flag<T: std::str::FromStr>(args: &[String], name: &str) -> horizon_client::Result<Option<T>> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    match args
        .get(i + 1)
        .filter(|v| !v.starts_with("--"))
        .map(|v| v.parse())
    {
        Some(Ok(value)) => Ok(Some(value)),
        _ => Err(format!("{name} needs a valid value").into()),
    }
}

/// Output oracle for one fixture: hash every encoded byte and the
/// re-encoded decoded state over `HASH_REPEATS` independent passes.
fn hash_pass(
    chunks: &[Arc<Chunk>],
    entities: &Entities,
    names: &Names,
    registry: &BlockRegistry,
    biomes: &Biomes,
    seed: u64,
) -> horizon_client::Result<(String, String)> {
    let snapshots = save::chunks_with_block_entities(chunks, entities, names);
    let bytes = serialize(&snapshots, registry, biomes);
    let mut enc = Digest::new();
    let mut dec = Digest::new();
    // The fixture only uses `seed % 1000` (see `fixture`), so count that
    // effective value: seeds differing by a multiple of 1000 produce
    // byte-identical output and must hash identically.
    enc.count((seed % 1000) as usize);
    for b in &bytes {
        enc.len_prefixed(b);
    }
    for b in &bytes {
        let (root, _) = nbt::read_named(b, Limits::default()).unwrap();
        let decoded = save::decode(&root, registry, biomes).unwrap();
        dec.len_prefixed(&serialize(std::slice::from_ref(&decoded), registry, biomes)[0]);
        dec.count(decoded.block_entities.len());
        dec.count(decoded.saved.as_ref().map_or(0, |e| e.block_entities.len()));
    }
    Ok((enc.hex(), dec.hex()))
}

fn checked_hashes(
    chunks: &[Arc<Chunk>],
    entities: &Entities,
    names: &Names,
    registry: &BlockRegistry,
    biomes: &Biomes,
    seed: u64,
) -> horizon_client::Result<(String, String)> {
    let first = hash_pass(chunks, entities, names, registry, biomes, seed)?;
    for _ in 1..HASH_REPEATS {
        if hash_pass(chunks, entities, names, registry, biomes, seed)? != first {
            return Err(format!(
                "output hash mismatch across repeats: encoded {}, decoded {}",
                first.0, first.1
            )
            .into());
        }
    }
    Ok(first)
}

fn combined_hash(pairs: &[(String, String)]) -> (String, String, String) {
    let mut enc = Digest::new();
    let mut dec = Digest::new();
    for (e, d) in pairs {
        enc.bytes(e.as_bytes());
        dec.bytes(d.as_bytes());
    }
    let mut both = Digest::new();
    both.bytes(enc.hex().as_bytes());
    both.bytes(dec.hex().as_bytes());
    (both.hex(), enc.hex(), dec.hex())
}

fn measure(mut f: impl FnMut(), repetitions: usize) -> f64 {
    let start = Instant::now();
    for _ in 0..repetitions {
        f();
    }
    start.elapsed().as_secs_f64() * 1e6 / repetitions as f64
}

/// µs of one pass over `items` for each of `rounds` passes, in run order,
/// dropping each result.
fn samples_us<T, U>(items: &[T], mut f: impl FnMut(&T) -> U, rounds: usize) -> Vec<f64> {
    (0..rounds)
        .map(|_| {
            let start = Instant::now();
            for item in items {
                black_box(f(item));
            }
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect()
}

/// Alternating timings of `before`/`after`; returns every sample (µs per
/// one closure call) for each side plus the repetitions per sample. The
/// sample count must be odd for the printed median to be the middle sample.
/// `single_rep` (the `--small` shape) skips the adaptive repetition count,
/// which would otherwise run a small batch thousands of times.
fn compare(
    mut before: impl FnMut(),
    mut after: impl FnMut(),
    samples: usize,
    single_rep: bool,
) -> (Vec<f64>, Vec<f64>, usize) {
    for _ in 0..if single_rep { 1 } else { 5 } {
        before();
        after();
    }
    let repetitions = if single_rep {
        1
    } else {
        let estimate = measure(&mut before, 1).max(measure(&mut after, 1));
        (10_000.0 / estimate.max(0.01)).ceil().clamp(1.0, 10_000.0) as usize
    };
    let mut old = Vec::new();
    let mut new = Vec::new();
    for i in 0..samples {
        if i % 2 == 0 {
            old.push(measure(&mut before, repetitions));
            new.push(measure(&mut after, repetitions));
        } else {
            new.push(measure(&mut after, repetitions));
            old.push(measure(&mut before, repetitions));
        }
    }
    (old, new, repetitions)
}

fn main() -> horizon_client::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|arg| arg == "--small");
    let json = args.iter().any(|arg| arg == "--json");
    let include_nbt = args.iter().any(|arg| arg == "--nbt");
    let seed: u64 = flag(&args, "--seed")?.unwrap_or(DEFAULT_SEED);
    let chunk_count: usize = flag(&args, "--chunks")?.unwrap_or(if small { 8 } else { 256 });
    let rounds_opt: Option<usize> = flag(&args, "--rounds")?;
    if chunk_count == 0 {
        return Err("--chunks must be at least 1".into());
    }
    if rounds_opt == Some(0) {
        return Err("--rounds must be at least 1".into());
    }
    let (registry, biomes) = encoding_fixture()?;
    if args.iter().any(|arg| arg == "--split") {
        // One column batch, its four save-and-load stages timed apart, so a
        // change to one stage shows without the others. `--density N` picks the
        // fixture's block entities per column (default 48, the storage one).
        let density: usize = flag(&args, "--density")?.unwrap_or(48);
        let (chunks, entities, names) = fixture(density, chunk_count, seed);
        let (encoded_hash, decoded_hash) =
            checked_hashes(&chunks, &entities, &names, &registry, &biomes, seed)?;
        let mut combined = Digest::new();
        combined.bytes(encoded_hash.as_bytes());
        combined.bytes(decoded_hash.as_bytes());
        let output_hash = combined.hex();
        let rounds = rounds_opt.unwrap_or(if small { 1 } else { SPLIT_ROUNDS });
        let snapshots = save::chunks_with_block_entities(&chunks, &entities, &names);
        let total_entities = snapshot_entities(&snapshots);
        let encode_samples =
            samples_us(&snapshots, |c| save::encode(c, &registry, &biomes), rounds);
        let encoded: Vec<_> = snapshots
            .iter()
            .map(|c| save::encode(c, &registry, &biomes))
            .collect();
        let write_samples = samples_us(
            &encoded,
            |t| nbt::write_named(t, Limits::default()).unwrap(),
            rounds,
        );
        let bytes: Vec<Vec<u8>> = encoded
            .iter()
            .map(|t| nbt::write_named(t, Limits::default()).unwrap())
            .collect();
        let read_samples = samples_us(
            &bytes,
            |b| nbt::read_named(b, Limits::default()).unwrap(),
            rounds,
        );
        let roots: Vec<_> = bytes
            .iter()
            .map(|b| nbt::read_named(b, Limits::default()).unwrap().0)
            .collect();
        let decode_samples = samples_us(
            &roots,
            |r| save::decode(r, &registry, &biomes).unwrap(),
            rounds,
        );
        let total_bytes: usize = bytes.iter().map(Vec::len).sum();
        if json {
            let phase = |name: &str, samples: &[f64]| PhaseStat {
                name: name.to_string(),
                samples_ns: samples
                    .iter()
                    .map(|us| us * 1000.0 / chunk_count as f64)
                    .collect(),
                chunks: chunk_count,
                entities: total_entities,
            };
            print_json(
                &[
                    phase("encode", &encode_samples),
                    phase("write", &write_samples),
                    phase("read", &read_samples),
                    phase("decode", &decode_samples),
                ],
                "split",
                seed,
                small,
                chunk_count,
                total_entities,
                rounds,
                &output_hash,
                &encoded_hash,
                &decoded_hash,
                total_bytes,
            );
            return Ok(());
        }
        eprintln!(
            "output_hash {output_hash} (encoded {encoded_hash}, decoded {decoded_hash}; {HASH_REPEATS} repeats identical, {total_entities} entities)"
        );
        let best = |samples: &[f64]| samples.iter().fold(f64::INFINITY, |a, &b| a.min(b));
        println!(
            "encode {:.0} us, write {:.0} us, read {:.0} us, decode {:.0} us, {} bytes, {density} entities/column, {chunk_count} chunks",
            best(&encode_samples),
            best(&write_samples),
            best(&read_samples),
            best(&decode_samples),
            total_bytes
        );
        return Ok(());
    }
    let samples = rounds_opt.unwrap_or(if small { 3 } else { CSV_SAMPLES });
    if samples.is_multiple_of(2) {
        return Err("--rounds must be odd in the snapshot comparison".into());
    }
    let mut counts: Vec<usize> = [0, 1, 16, 64, 256]
        .into_iter()
        .filter(|&c| c <= chunk_count)
        .collect();
    if !counts.contains(&chunk_count) {
        counts.push(chunk_count);
    }
    if !json {
        println!(
            "stage,fixture,chunks,world_entities,world_names,saved_entities,bytes,before_us,after_us,speedup,samples,reps"
        );
    }
    let mut phases: Vec<PhaseStat> = Vec::new();
    let mut hash_pairs: Vec<(String, String)> = Vec::new();
    let mut top_entities = 0usize;
    let mut top_bytes = 0usize;
    for (name, density) in [("village", 12), ("storage", 48)] {
        let (chunks, entities, names) = fixture(density, chunk_count, seed);
        hash_pairs.push(checked_hashes(
            &chunks, &entities, &names, &registry, &biomes, seed,
        )?);
        for count in &counts {
            let count = *count;
            let batch = &chunks[..count];
            let before = baseline(batch, &entities, &names);
            let after = save::chunks_with_block_entities(batch, &entities, &names);
            for (a, b) in before.iter().zip(&after) {
                assert_eq!(a.block_names, b.block_names);
            }
            let encoded = serialize(&before, &registry, &biomes);
            assert_eq!(
                encoded,
                serialize(&after, &registry, &biomes),
                "exact NBT bytes: {name}/{count}"
            );
            let bytes: usize = encoded.iter().map(Vec::len).sum();
            let batch_entities = snapshot_entities(&after);
            if count == chunk_count {
                top_bytes = bytes;
                top_entities = batch_entities;
            }
            for encode in [false, true] {
                if encode && !include_nbt {
                    continue;
                }
                let run = |optimized| {
                    let snapshots = if optimized {
                        save::chunks_with_block_entities(
                            black_box(batch),
                            black_box(&entities),
                            black_box(&names),
                        )
                    } else {
                        baseline(black_box(batch), black_box(&entities), black_box(&names))
                    };
                    if encode {
                        black_box(serialize(black_box(&snapshots), &registry, &biomes));
                    }
                    black_box(snapshots);
                };
                let (old_samples, new_samples, reps) =
                    compare(|| run(false), || run(true), samples, small);
                let (old, new) = (median(&old_samples), median(&new_samples));
                if count > 0 {
                    let stage = if encode { "snapshot+nbt" } else { "snapshot" };
                    for (side, values) in [("baseline", &old_samples), ("optimized", &new_samples)]
                    {
                        phases.push(PhaseStat {
                            name: format!("{stage} {name} chunks={count} {side}"),
                            samples_ns: values
                                .iter()
                                .map(|us| us * 1000.0 / count as f64)
                                .collect(),
                            chunks: count,
                            entities: batch_entities,
                        });
                    }
                }
                if !json {
                    println!(
                        "{},{name},{count},{},{},{},{bytes},{old:.3},{new:.3},{:.3},{samples},{reps}",
                        if encode { "snapshot+nbt" } else { "snapshot" },
                        entities.len(),
                        names.len(),
                        count * density,
                        old / new
                    );
                }
            }
        }
    }
    let (output_hash, encoded_hash, decoded_hash) = combined_hash(&hash_pairs);
    if json {
        print_json(
            &phases,
            "csv",
            seed,
            small,
            chunk_count,
            top_entities,
            samples,
            &output_hash,
            &encoded_hash,
            &decoded_hash,
            top_bytes,
        );
    } else {
        eprintln!(
            "output_hash {output_hash} (encoded {encoded_hash}, decoded {decoded_hash}; {HASH_REPEATS} repeats identical)"
        );
    }
    Ok(())
}
