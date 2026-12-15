//! Autosave async-writer queue + snapshot-under-load baseline: `cargo run
//! --profile fast -p horizon-client-lib --example autosave_bench -- --json
//! --repeats 5 --scratch <dir>` (`--small` shrinks the fixture for callgrind).
//!
//! Exercises the real `SaveDir` async path (`save_later` → pending-map
//! registration → writer thread → `flush`) exactly as an autosave does, with
//! deterministic synthetic chunks (no prepared game resources: the block
//! registry and biomes are built in-memory, as in `save_batch_bench`):
//!
//! - `enqueue_snapshot`: time to snapshot-register-submit every generation
//!   of the working set (four passes over them) on an idle writer.
//! - `enqueue_under_load`: the same while a filler batch keeps the writer
//!   busy (wall time, so any backpressure wait is counted as tick delay).
//! - `load_under_write`: loading the working set while its writes are still
//!   queued (loads see the pending snapshot).
//! - `coalesce_flush`: wall time to `flush()` after several generations of
//!   the same keys were enqueued back to back (only the newest write per key
//!   reaches the disk).
//!
//! All setup is outside the timed regions. After the timed repeats the
//! bench flushes, loads every working chunk back and hashes its blocks,
//! biomes and light; the hash must equal the final generation's, and the
//! process exits non-zero on any mismatch. The printed hash is the
//! end-state oracle: a behaviour-preserving change prints the same value.
extern crate horizon_client_lib as horizon_client;
use horizon_client::{
    biome::Biomes,
    chunk::{BIOME_STRATEGY, Chunk, LevelShape, block_strategy},
    save::SaveDir,
};
use horizon_core::{nbt::Tag, paletted::PalettedContainer};
use horizon_world::{DATA_VERSION, registry::BlockRegistry};
use std::{
    hint::black_box,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

type Error = Box<dyn std::error::Error>;

const STATES: [&str; 6] = [
    "minecraft:air",
    "minecraft:stone",
    "minecraft:dirt",
    "minecraft:grass_block",
    "minecraft:sand",
    "minecraft:water",
];

/// Deterministic hash of a cell coordinate (fixed seed by construction).
fn cell_hash(x: i32, y: i32, z: i32, salt: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ (z as u32).wrapping_mul(0x27D4_EB2D)
        ^ salt.wrapping_mul(0x1656_67B1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ h >> 12
}

/// One synthetic chunk: deterministic terrain in the first eight sections
/// (`y` -64..64), with a generation marker stamped near the top so each
/// generation's snapshot differs from the last.
fn fixture_chunk(x: i32, z: i32, generation: u32) -> Chunk {
    let mut chunk = Chunk::empty(x, z);
    chunk.lit = true;
    for (si, section) in chunk.sections.iter_mut().enumerate().take(8) {
        let base_y = -64 + si as i32 * 16;
        let mut blocks = [1u32; 4096];
        for (i, block) in blocks.iter_mut().enumerate() {
            let (lx, ly, lz) = (i & 15, base_y + (i >> 8) as i32, (i >> 4 & 15) as i32);
            let (wx, wz) = (x * 16 + lx as i32, z * 16 + lz);
            let surface = 8 + (cell_hash(wx, 0, wz, 7) % 24) as i32;
            *block = match ly {
                _ if ly < surface - 3 => 1 + cell_hash(wx, ly, wz, 1) % 2,
                _ if ly < surface => 2,
                _ if ly == surface => 3 + cell_hash(wx, ly, wz, 3) % 3,
                _ if ly <= surface + 2 => 5,
                _ => 0,
            };
        }
        let section = Arc::make_mut(section);
        section.blocks = PalettedContainer::from_values(block_strategy(), &blocks);
        section.biomes = PalettedContainer::from_values(BIOME_STRATEGY, &vec![0u32; 64]);
    }
    if generation > 0 {
        let marker = 1 + generation % 5;
        for dx in 0..4 {
            for dz in 0..4 {
                chunk.set(
                    (generation as i32 + dx) % 16,
                    40,
                    (generation as i32 + dz) % 16,
                    marker,
                );
            }
        }
    }
    chunk
}

fn fixture_registry() -> Result<&'static BlockRegistry, Error> {
    let names: Vec<String> = STATES.iter().map(|s| s.to_string()).collect();
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        (
            "states",
            Tag::List(
                names
                    .iter()
                    .map(|n| Tag::String(n.as_str().into()))
                    .collect(),
            ),
        ),
        (
            "defaults",
            Tag::compound(
                names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.as_str(), Tag::Int(i as i32))),
            ),
        ),
    ]))?;
    Ok(Box::leak(Box::new(registry)))
}

/// Synthetic biomes (one biome, id 0), built under `dir` and removed again:
/// no prepared game resources needed beyond what `Biomes::load` reads here.
fn fixture_biomes(dir: &Path) -> Result<Arc<Biomes>, Error> {
    let textures = dir.join("assets/minecraft/textures/colormap");
    let biomes = dir.join("data/minecraft/worldgen/biome");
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
    let loaded = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        dir.to_path_buf(),
    ));
    std::fs::remove_dir_all(dir)?;
    Ok(Arc::new(loaded?))
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

/// Median and MAD of `samples`, in the shared bench JSON shape.
fn stats(samples: &[f64]) -> serde_json::Value {
    assert!(
        !samples.is_empty(),
        "benchmark must record at least one sample"
    );
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    serde_json::json!({
        "samples_ms": samples,
        "median_ms": middle,
        "mad_ms": mad,
        "mad_over_median": ratio,
    })
}

/// A timed region, wall time. (No thread-CPU clock: the rustix vdso path
/// behind it segfaults under callgrind, and `--small` must profile clean.)
struct Timer {
    wall: Instant,
}

impl Timer {
    fn start() -> Self {
        Self {
            wall: Instant::now(),
        }
    }

    /// `(milliseconds, timer name)` for the region just run.
    fn elapsed(&self) -> (f64, &'static str) {
        (self.elapsed_wall(), "wall")
    }

    fn elapsed_wall(&self) -> f64 {
        self.wall.elapsed().as_secs_f64() * 1e3
    }
}

fn fnv(h: &mut u64, value: u64) {
    *h ^= value;
    *h = h.wrapping_mul(0x0000_0100_0000_01B3);
}

/// FNV-1a over every block, biome and light cell of `chunks`, in order.
fn hash_chunks(chunks: &[Chunk]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for chunk in chunks {
        fnv(&mut h, chunk.x as u32 as u64);
        fnv(&mut h, (chunk.z as u32 as u64) << 32);
        for section in &chunk.sections {
            for i in 0..4096 {
                fnv(
                    &mut h,
                    section.blocks.get(i) as u64 | ((section.light.get(i) as u64) << 32),
                );
            }
            for i in 0..64 {
                fnv(&mut h, section.biomes.get(i) as u64);
            }
        }
    }
    h
}

struct Args {
    json: bool,
    small: bool,
    repeats: usize,
    chunks: usize,
    generations: usize,
    scratch: PathBuf,
}

fn parse_args() -> Result<Args, Error> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut json = false;
    let mut small = false;
    let mut repeats: Option<usize> = None;
    let mut chunks: Option<usize> = None;
    let mut generations: Option<usize> = None;
    let mut scratch: Option<PathBuf> = None;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--repeats" | "--chunks" | "--generations" | "--scratch" => {
                let value = argv
                    .get(i + 1)
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("{} needs a value", argv[i]))?;
                i += 1;
                match argv[i - 1].as_str() {
                    "--repeats" => {
                        repeats = Some(
                            value
                                .parse()
                                .map_err(|_| "--repeats needs a positive integer")?,
                        )
                    }
                    "--chunks" => {
                        chunks = Some(
                            value
                                .parse()
                                .map_err(|_| "--chunks needs a positive integer")?,
                        )
                    }
                    "--generations" => {
                        generations = Some(
                            value
                                .parse()
                                .map_err(|_| "--generations needs a positive integer")?,
                        )
                    }
                    _ => scratch = Some(PathBuf::from(value)),
                }
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
        i += 1;
    }
    let repeats = repeats.unwrap_or(5);
    if repeats == 0 {
        return Err("--repeats must be at least 1".into());
    }
    let generations = generations.unwrap_or(if small { 2 } else { 4 });
    if generations == 0 {
        return Err("--generations must be at least 1".into());
    }
    let chunks = chunks.unwrap_or(if small { 16 } else { 256 });
    if chunks == 0 {
        return Err("--chunks must be at least 1".into());
    }
    let scratch = scratch.unwrap_or_else(std::env::temp_dir);
    Ok(Args {
        json,
        small,
        repeats,
        chunks,
        generations,
        scratch,
    })
}

fn run(args: &Args) -> Result<serde_json::Value, Error> {
    let root = args
        .scratch
        .join(format!("horizon-autosave-bench-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let result = run_inner(args, &root);
    let _ = std::fs::remove_dir_all(&root);
    result
}

fn run_inner(args: &Args, root: &Path) -> Result<serde_json::Value, Error> {
    let registry = fixture_registry()?;
    let biomes = fixture_biomes(&root.join("biome-fixture"))?;

    // Setup (all outside timed regions): the working set's generations and
    // a disjoint filler set that keeps the writer busy.
    let side = (args.chunks as f64).sqrt().ceil() as i32;
    let keys: Vec<(i32, i32)> = (0..args.chunks)
        .map(|i| (i as i32 % side, i as i32 / side))
        .collect();
    let generations: Vec<Vec<Arc<Chunk>>> = (0..args.generations)
        .map(|g| {
            keys.iter()
                .map(|&(x, z)| Arc::new(fixture_chunk(x, z, g as u32)))
                .collect()
        })
        .collect();
    let filler: Vec<Arc<Chunk>> = keys
        .iter()
        .map(|&(x, z)| Arc::new(fixture_chunk(x + 64, z + 64, 0)))
        .collect();

    let save = SaveDir::new(root.join("world"), LevelShape::OVERWORLD);
    let mut phases: Vec<(&'static str, Vec<f64>, &'static str)> = Vec::new();
    let mut record = |name: &'static str, value: f64, timer: &'static str| match phases
        .iter_mut()
        .find(|(n, _, _)| *n == name)
    {
        Some((_, samples, _)) => samples.push(value),
        None => phases.push((name, vec![value], timer)),
    };
    let mut loaded_under_write = 0usize;
    let mut active_before_flush = 0usize;

    // One untimed repeat first: writer thread, compression pool and caches
    // warm up outside every timed region.
    for repeat in 0..=args.repeats {
        let timed = repeat > 0;
        // Idle writer: the tick thread's snapshot+register+submit cost.
        // Four passes over the generations, so the sample is long enough
        // for repeat-to-repeat agreement on a shared machine.
        let timer = Timer::start();
        for _ in 0..4 {
            for generation in &generations {
                save.save_later(generation, registry, &biomes)?;
            }
        }
        let (ms, timer_name) = timer.elapsed();
        if timed {
            record("enqueue_snapshot", ms, timer_name);
        }
        save.flush()?;

        // Writer busy with the filler batch: the same enqueues under load,
        // then loads of the working set while its writes are queued.
        save.save_later(&filler, registry, &biomes)?;
        let timer = Timer::start();
        for _ in 0..4 {
            for generation in &generations {
                save.save_later(generation, registry, &biomes)?;
            }
        }
        let (ms, timer_name) = timer.elapsed();
        if timed {
            record("enqueue_under_load", ms, timer_name);
        }

        let timer = Timer::start();
        for &(x, z) in &keys {
            let loaded = black_box(save.load(x, z, registry, &biomes).is_some());
            if timed {
                loaded_under_write += usize::from(loaded);
            }
        }
        let (ms, timer_name) = timer.elapsed();
        if timed {
            record("load_under_write", ms, timer_name);
        }

        save.flush()?;

        // A fresh back-to-back burst of every generation, flushed at once:
        // the backlog is still queued when the flush starts, so its wall
        // time is the writer draining the coalesced writes (only the
        // newest record per key is written).
        for generation in &generations {
            save.save_later(generation, registry, &biomes)?;
        }
        active_before_flush = save.active_chunk_writes();
        let timer = Timer::start();
        save.flush()?;
        if timed {
            record("coalesce_flush", timer.elapsed_wall(), "wall");
        }
    }

    // End-state oracle (untimed): flush, load back, hash; the newest
    // generation per key must be what reached the disk.
    save.flush()?;
    let expected: Vec<Chunk> = generations
        .last()
        .expect("at least one generation")
        .iter()
        .map(|c| (**c).clone())
        .collect();
    let expected_hash = hash_chunks(&expected);
    let mut loaded = Vec::with_capacity(keys.len());
    for &(x, z) in &keys {
        loaded.push(
            save.load(x, z, registry, &biomes)
                .ok_or_else(|| format!("chunk {x},{z} missing after flush"))?,
        );
    }
    let hash = hash_chunks(&loaded);
    drop(save);

    let report = serde_json::json!({
        "bench": "autosave_bench",
        "small": args.small,
        "chunks": args.chunks,
        "generations": args.generations,
        "repeats": args.repeats,
        "loaded_under_write": loaded_under_write,
        "active_chunk_writes_before_flush": active_before_flush,
        "phases": phases
            .iter()
            .map(|(name, samples, timer)| (name.to_string(), {
                let mut value = stats(samples);
                value["timer"] = serde_json::json!(timer);
                value
            }))
            .collect::<serde_json::Map<String, serde_json::Value>>(),
        "end_state_hash": format!("{hash:016x}"),
        "expected_hash": format!("{expected_hash:016x}"),
        "hash_match": hash == expected_hash,
    });
    if hash != expected_hash {
        eprintln!("autosave_bench: end-state hash {hash:016x} != expected {expected_hash:016x}");
        std::process::exit(1);
    }
    Ok(report)
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("autosave_bench: {error}");
            std::process::exit(2);
        }
    };
    let report = match run(&args) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("autosave_bench: {error}");
            std::process::exit(1);
        }
    };
    if args.json {
        println!("{report}");
    } else {
        println!(
            "autosave_bench chunks={} generations={} repeats={} loaded_under_write={} active_before_flush={}",
            report["chunks"],
            report["generations"],
            report["repeats"],
            report["loaded_under_write"],
            report["active_chunk_writes_before_flush"],
        );
        for (name, value) in report["phases"].as_object().expect("phases object").iter() {
            let ratio = value["mad_over_median"].as_f64().unwrap_or(f64::NAN) * 100.0;
            println!(
                "  {name} ({}): median {:.3} ms, MAD {:.3} ms ({ratio:.2}%)",
                value["timer"].as_str().unwrap_or("?"),
                value["median_ms"].as_f64().unwrap_or(f64::NAN),
                value["mad_ms"].as_f64().unwrap_or(f64::NAN),
            );
        }
        println!(
            "end-state hash {} (match: {})",
            report["end_state_hash"].as_str().unwrap_or("?"),
            report["hash_match"],
        );
    }
}
