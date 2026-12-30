use horizon_assets::resource_source::ResourceRoot;
use horizon_chunk_codec::{ChunkCodec, Codec, DeltaCodec, SaveRecord};
use horizon_client_lib::{
    Result,
    assets::Assets,
    biome::Biomes,
    chunk::{Chunk, LevelShape, set_block_states},
    save::{self, BackendContext, SaveDir, SaveTables},
};
use horizon_core::{
    nbt::{self, Limits, Tag},
    random::{RandomSource, XoroshiroRandom},
};
use horizon_world::{
    heightmap::HeightmapState, region::RegionFile, registry::BlockStateId,
    worldgen::terrain::TerrainBlockStates,
};
use std::{fs, path::PathBuf, sync::Arc, time::Instant};

fn main() -> Result<()> {
    let usage = "usage: delta_savings --resources DIR --dimension DIR";
    let (mut resources, mut dimension) = (None, None);
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let setting = match arg.to_str() {
            Some("--resources") if resources.is_none() => &mut resources,
            Some("--dimension") if dimension.is_none() => &mut dimension,
            _ => return Err(usage.into()),
        };
        *setting = Some(PathBuf::from(args.next().ok_or(usage)?));
    }
    let resources = resources.ok_or(usage)?;
    let dimension = dimension.ok_or(usage)?;
    let shape = match dimension.file_name().and_then(|name| name.to_str()) {
        Some("the_nether" | "DIM-1") => LevelShape::NETHER,
        Some("the_end" | "DIM1") => LevelShape::END,
        _ => LevelShape::OVERWORLD,
    };
    let assets = Assets::load(&resources)?;
    let biomes = Biomes::load_for_server(&ResourceRoot::directory(resources))?;
    let registry = &assets.registry;
    let stone = registry
        .default_state("minecraft:stone")
        .ok_or("missing stone")?
        .0;
    let cobble = registry
        .default_state("minecraft:cobblestone")
        .ok_or("missing cobblestone")?
        .0;
    set_block_states(registry.len());
    let tables = Arc::new(SaveTables::new(&assets));
    let saves = SaveDir::new(dimension.clone(), shape);
    let _ = saves.tables.set(tables.clone());
    let context = || BackendContext {
        registry,
        biomes: &biomes,
        tables: Some(&tables),
        shape,
    };
    let full = ChunkCodec::new(Codec::default());
    let mut tracker = DeltaCodec::new(Codec::default());
    let export = |chunk: &Chunk| {
        nbt::write_named(
            &save::encode_with(chunk, registry, &biomes, Some(&tables), shape),
            Limits::saved(),
        )
    };

    let mut regions = fs::read_dir(dimension.join("region"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    regions.retain(|path| path.extension().is_some_and(|ext| ext == "mca"));
    regions.sort_unstable();
    let mut random = XoroshiroRandom::new(42);
    let (mut skipped, mut fallbacks) = (0, 0);
    let mut samples = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    println!("x,z,full_bytes,full_ns,tracked_bytes,tracked_ns,tracked_kind");
    for path in regions {
        let mut region = RegionFile::open(path)?;
        let positions: Vec<_> = region.chunks().map(|(pos, _)| pos).collect();
        for pos in positions {
            let Some(mut chunk) = saves.load(pos.x, pos.z, registry, &biomes) else {
                let source = region.read(pos)?.ok_or("listed chunk is absent")?;
                let tag = source.nbt(Limits::saved())?;
                if matches!(tag.tag.get("status").or_else(|| tag.tag.get("Status")), Some(Tag::String(status)) if matches!(status.to_string_lossy().as_str(), "minecraft:full" | "full"))
                {
                    return Err(
                        format!("Anvil could not load full chunk {},{}", pos.x, pos.z).into(),
                    );
                }
                skipped += 1;
                continue;
            };
            if (chunk.x, chunk.z) != (pos.x, pos.z) {
                return Err("chunk coordinates do not match region slot".into());
            }
            let base = tracker.encode(&chunk, None, &context())?;
            let SaveRecord::Full(base_bytes) = &base.record else {
                return Err("expected an initial full record".into());
            };
            let base_bytes = base_bytes.clone();
            tracker.confirm_durable(base);
            edit(&mut chunk, &assets, shape, &mut random, stone, cobble);

            let start = Instant::now();
            let full_record = full.encode_chunk(&chunk, None, &context())?;
            let full_ns = start.elapsed().as_nanos();
            let start = Instant::now();
            let saved = tracker.encode(&chunk, None, &context())?;
            let tracked_ns = start.elapsed().as_nanos();
            let (record, kind, actual) = match &saved.record {
                SaveRecord::Full(bytes) => {
                    fallbacks += 1;
                    (
                        bytes,
                        "full",
                        full.decode_with_delta(bytes, None, &context())?,
                    )
                }
                SaveRecord::Delta(bytes) => (
                    bytes,
                    "delta",
                    full.decode_with_delta(&base_bytes, Some(bytes), &context())?,
                ),
            };
            if export(&chunk)? != export(&actual)? {
                return Err(format!("round trip differs at {},{}", pos.x, pos.z).into());
            }
            let sample = [
                full_record.len() as u128,
                full_ns,
                record.len() as u128,
                tracked_ns,
            ];
            for (series, value) in samples.iter_mut().zip(sample) {
                series.push(value);
            }
            println!(
                "{},{},{},{},{},{},{kind}",
                pos.x, pos.z, sample[0], sample[1], sample[2], sample[3]
            );
            tracker.forget((pos.x, pos.z));
        }
    }
    let count = samples[0].len();
    if count == 0 {
        return Err("no full chunks in this dimension".into());
    }
    println!(
        "{count} chunks: {} deltas, {fallbacks} full fallbacks, {skipped} non-full chunks skipped",
        count - fallbacks
    );
    for (label, series) in ["full bytes", "full ns", "tracked bytes", "tracked ns"]
        .into_iter()
        .zip(&mut samples)
    {
        series.sort_unstable();
        println!(
            "{label}: median {}, p90 {}",
            series[(count - 1) / 2],
            series[(count * 9).div_ceil(10) - 1]
        );
    }
    Ok(())
}

fn edit(
    chunk: &mut Chunk,
    assets: &Assets,
    shape: LevelShape,
    random: &mut XoroshiroRandom,
    stone: u32,
    cobble: u32,
) {
    let x = random.next_int() & 15;
    let z = random.next_int() & 15;
    let surface = chunk.world_surface(x, z, |id| {
        assets.properties.heightmap_state(BlockStateId(id)).is_air()
    });
    let near = (surface - 1 - (random.next_int() & 3)).clamp(shape.min_y, shape.max_y() - 1);
    let lower = ((near & !15) - 1 - (random.next_int() & 3)).max(shape.min_y);
    for y in [near, lower]
        .into_iter()
        .take(1 + (random.next_int() & 1) as usize)
    {
        for offset in 0..4 {
            let bx = (x + (offset & 1)) & 15;
            let bz = (z + (offset >> 1)) & 15;
            if chunk
                .block_entities
                .iter()
                .any(|(pos, _)| *pos == (chunk.x * 16 + bx, y, chunk.z * 16 + bz))
            {
                continue;
            }
            let replacement = if chunk.get(bx, y, bz) == cobble {
                stone
            } else {
                cobble
            };
            chunk.set(bx, y, bz, replacement);
        }
    }
}
