//! Deterministic `SaveDir` compression-pool benchmark:
//! `cargo run --profile fast -p horizon-client-lib --example compression_pool_bench -- --repeats 5`
//!
//! Exercises the real `SaveDir` path (`save_later` -> writer thread ->
//! `compression_pool` -> region write -> `flush`) with deterministic synthetic
//! chunks, then reloads every chunk via `SaveDir::load` and hashes its blocks,
//! biomes, and light as an end-state oracle.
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

fn cell_hash(x: i32, y: i32, z: i32, salt: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ (z as u32).wrapping_mul(0x27D4_EB2D)
        ^ salt.wrapping_mul(0x1656_67B1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ h >> 12
}

fn terrain_chunk(x: i32, z: i32) -> Chunk {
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
    chunk
}

fn light_chunk(x: i32, z: i32) -> Chunk {
    let mut chunk = Chunk::empty(x, z);
    chunk.lit = true;
    chunk.set(0, 0, 0, 1 + (cell_hash(x, 0, z, 11) % 5));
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

fn stats(samples: &[f64]) -> (f64, f64) {
    let mut scratch = samples.to_vec();
    let med = median(&mut scratch);
    for (dev, &sample) in scratch.iter_mut().zip(samples) {
        *dev = (sample - med).abs();
    }
    let mad = median(&mut scratch);
    (med, mad)
}

fn fnv(h: &mut u64, value: u64) {
    *h ^= value;
    *h = h.wrapping_mul(0x0000_0100_0000_01B3);
}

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
    repeats: usize,
    chunks: usize,
    scratch: PathBuf,
}

fn parse_args() -> Result<Args, Error> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut json = false;
    let mut repeats = 7usize;
    let mut chunks = 512usize;
    let mut scratch: Option<PathBuf> = None;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--json" => json = true,
            "--repeats" | "--chunks" | "--scratch" => {
                let value = argv
                    .get(i + 1)
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("{} needs a value", argv[i]))?;
                i += 1;
                match argv[i - 1].as_str() {
                    "--repeats" => repeats = value.parse()?,
                    "--chunks" => chunks = value.parse()?,
                    _ => scratch = Some(PathBuf::from(value)),
                }
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
        i += 1;
    }
    if repeats == 0 || chunks == 0 {
        return Err("--repeats and --chunks must be >= 1".into());
    }
    Ok(Args {
        json,
        repeats,
        chunks,
        scratch: scratch.unwrap_or_else(std::env::temp_dir),
    })
}

fn main() -> Result<(), Error> {
    let args = parse_args()?;
    let root = args.scratch.join(format!(
        "horizon-compression-pool-bench-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root)?;
    let res = run(&args, &root);
    let _ = std::fs::remove_dir_all(&root);
    res
}

fn run(args: &Args, root: &Path) -> Result<(), Error> {
    let registry = fixture_registry()?;
    let biomes = fixture_biomes(&root.join("biome-fixture"))?;

    let keys: Vec<(i32, i32)> = (0..args.chunks)
        .map(|i| ((i % 32) as i32, (i / 32) as i32))
        .collect();
    let light_batch: Vec<Arc<Chunk>> = keys
        .iter()
        .map(|&(x, z)| Arc::new(light_chunk(x, z)))
        .collect();
    let terrain_batch: Vec<Arc<Chunk>> = keys
        .iter()
        .map(|&(x, z)| Arc::new(terrain_chunk(x, z)))
        .collect();

    let save = SaveDir::new(root.join("world"), LevelShape::OVERWORLD);
    let mut light_samples = Vec::with_capacity(args.repeats);
    let mut terrain_samples = Vec::with_capacity(args.repeats);

    // Warmup repeat 0 is untimed.
    for repeat in 0..=args.repeats {
        let t0 = Instant::now();
        save.save_later(&light_batch, registry, &biomes)?;
        save.flush()?;
        let light_ms = t0.elapsed().as_secs_f64() * 1e3;

        let t1 = Instant::now();
        save.save_later(&terrain_batch, registry, &biomes)?;
        save.flush()?;
        let terrain_ms = t1.elapsed().as_secs_f64() * 1e3;

        if repeat > 0 {
            light_samples.push(light_ms);
            terrain_samples.push(terrain_ms);
        }
    }

    // Reload every saved terrain chunk and verify exact hash against input.
    let reloaded: Vec<Chunk> = keys
        .iter()
        .map(|&(x, z)| {
            save.load(x, z, registry, &biomes)
                .ok_or_else(|| format!("missing reloaded chunk ({x}, {z})"))
        })
        .collect::<Result<_, _>>()?;
    let expected_chunks: Vec<Chunk> = terrain_batch.iter().map(|c| (**c).clone()).collect();
    let got_hash = black_box(hash_chunks(&reloaded));
    let expected_hash = hash_chunks(&expected_chunks);
    if got_hash != expected_hash {
        return Err(format!(
            "reloaded chunk hash mismatch: got {got_hash:#018x}, expected {expected_hash:#018x}"
        )
        .into());
    }

    let (light_med, light_mad) = stats(&light_samples);
    let (terrain_med, terrain_mad) = stats(&terrain_samples);
    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "chunks": args.chunks,
                "repeats": args.repeats,
                "output_hash": format!("{got_hash:#018x}"),
                "light_flush_ms": { "median": light_med, "mad": light_mad, "samples": light_samples },
                "terrain_flush_ms": { "median": terrain_med, "mad": terrain_mad, "samples": terrain_samples },
            })
        );
    } else {
        println!(
            "compression_pool_bench (chunks={}, repeats={}, hash={got_hash:#018x})",
            args.chunks, args.repeats
        );
        println!("  light_flush:   median={light_med:.2} ms (MAD={light_mad:.2} ms)");
        println!("  terrain_flush: median={terrain_med:.2} ms (MAD={terrain_mad:.2} ms)");
    }
    Ok(())
}
