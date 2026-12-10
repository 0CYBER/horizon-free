//! Read-only round trip over a prepared game's vanilla dimensions.
use horizon_assets::resource_source::ResourceRoot;
use horizon_chunk_codec::{ChunkCodec, Codec, encode_tag};
use horizon_client_lib::{
    Result,
    assets::Assets,
    biome::Biomes,
    chunk::{LevelShape, set_block_states},
    save::{self, BackendChunk, BackendContext, SaveDir, SaveTables},
};
use horizon_core::{
    nbt::{self, Limits, Tag},
    position::ChunkPos,
};
use horizon_world::region::{ChunkRecord, RegionFile};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

fn codecs() -> [Codec; 3] {
    [Codec::None, Codec::Lz4, Codec::default()]
}

#[derive(Default)]
struct Counts {
    full: u64,
    nbt: u64,
    differences: u64,
    anvil_bytes: u64,
    record_bytes: u64,
}

fn main() -> Result<()> {
    let mut resources = None;
    let mut dimension = None;
    let mut dimension_type = None;
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: native_roundtrip --resources DIR --dimension DIR [--dimension-type overworld|the_nether|the_end]";
    while let Some(arg) = args.next() {
        let setting = match arg.to_str() {
            Some("--resources") if resources.is_none() => &mut resources,
            Some("--dimension") if dimension.is_none() => &mut dimension,
            Some("--dimension-type") if dimension_type.is_none() => &mut dimension_type,
            _ => return Err(usage.into()),
        };
        *setting = Some(args.next().ok_or(usage)?);
    }
    let resources = PathBuf::from(resources.ok_or(usage)?);
    let (dimension, shape) = resolve_dimension(
        Path::new(&dimension.ok_or(usage)?),
        dimension_type.as_deref(),
    )?;
    let assets = Assets::load(&resources)?;
    let biomes = Biomes::load_for_server(&ResourceRoot::directory(resources))?;
    let registry = assets.registry;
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
    let codecs = codecs();
    let engines = [
        ChunkCodec::new(context(), codecs[0])?,
        ChunkCodec::new(context(), codecs[1])?,
        ChunkCodec::new(context(), codecs[2])?,
    ];
    let mut counts = codecs.map(|_| Counts::default());
    let mut regions = fs::read_dir(dimension.join("region"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    regions.retain(|path| path.extension().is_some_and(|ext| ext == "mca"));
    regions.sort_unstable();
    for path in regions {
        compare_region(
            &mut RegionFile::open(path)?,
            &saves,
            &context(),
            &engines,
            &mut counts,
        )?;
    }
    for (codec, stats) in codecs.into_iter().zip(&counts) {
        println!(
            "{codec:?}: {} full, {} NBT, {} differences/errors, {} Anvil record bytes, {} output record bytes",
            stats.full, stats.nbt, stats.differences, stats.anvil_bytes, stats.record_bytes
        );
    }
    if counts
        .iter()
        .any(|stats| stats.differences != 0 || stats.full + stats.nbt == 0)
    {
        return Err("round trip failed or the dimension has no chunk records".into());
    }
    Ok(())
}

fn compare_region(
    region: &mut RegionFile,
    saves: &SaveDir,
    context: &BackendContext<'_>,
    engines: &[ChunkCodec<'_>; 3],
    counts: &mut [Counts; 3],
) -> Result<()> {
    let positions: Vec<_> = region.chunks().map(|(pos, _)| pos).collect();
    for pos in positions {
        let source = region.read(pos)?.ok_or("listed chunk is absent")?;
        let chunk = saves.decode_anvil_record(&source, context.registry, context.biomes)?;
        for ((codec, engine), stats) in codecs().into_iter().zip(engines).zip(counts.iter_mut()) {
            stats.anvil_bytes += 1 + source.compressed.len() as u64;
            if chunk.is_some() {
                stats.full += 1;
            } else {
                stats.nbt += 1;
            }
            match compare(engine, codec, context, &source, pos, chunk.as_ref()) {
                Ok((bytes, true)) => stats.record_bytes += bytes as u64,
                outcome => {
                    stats.differences += 1;
                    let reason = match outcome {
                        Ok((bytes, false)) => {
                            stats.record_bytes += bytes as u64;
                            "vanilla NBT bytes differ".into()
                        }
                        Ok((_, true)) => unreachable!(),
                        Err(err) => err.to_string(),
                    };
                    if stats.differences <= 8 {
                        eprintln!("{codec:?} at {}, {}: {reason}", pos.x, pos.z);
                    }
                }
            }
        }
    }
    Ok(())
}

fn resolve_dimension(
    dimension: &Path,
    dimension_type: Option<&OsStr>,
) -> Result<(PathBuf, LevelShape)> {
    let dimension = dimension.canonicalize()?;
    let shape = if let Some(dimension_type) = dimension_type {
        match dimension_type.to_str() {
            Some("overworld") => LevelShape::OVERWORLD,
            Some("the_nether") => LevelShape::NETHER,
            Some("the_end") => LevelShape::END,
            _ => return Err("dimension type must be overworld, the_nether or the_end".into()),
        }
    } else {
        match dimension.file_name().and_then(OsStr::to_str) {
            Some("the_nether" | "DIM-1") => LevelShape::NETHER,
            Some("the_end" | "DIM1") => LevelShape::END,
            _ => LevelShape::OVERWORLD,
        }
    };
    Ok((dimension, shape))
}

fn compare(
    codec: &ChunkCodec<'_>,
    compressor: Codec,
    context: &BackendContext<'_>,
    source: &ChunkRecord,
    pos: ChunkPos,
    original: Option<&horizon_client_lib::chunk::Chunk>,
) -> Result<(usize, bool)> {
    let export = |chunk| {
        save::encode_with(
            chunk,
            context.registry,
            context.biomes,
            context.tables,
            context.shape,
        )
    };
    let (record, expected) = match original {
        Some(chunk) if (chunk.x, chunk.z) == (pos.x, pos.z) => {
            (codec.encode_chunk(chunk, None)?, export(chunk))
        }
        Some(_) => return Err("chunk coordinates do not match region slot".into()),
        None => {
            let tag = source.nbt(Limits::saved())?;
            if matches!(tag.tag.get("Status"), Some(Tag::String(status)) if matches!(status.to_string_lossy().as_str(), "minecraft:full" | "full"))
            {
                return Err("Anvil could not load a full chunk".into());
            }
            (encode_tag(&tag, compressor)?, tag)
        }
    };
    let actual = match codec.decode_chunk(&record)? {
        BackendChunk::Chunk(chunk) if original.is_some() => export(&chunk),
        BackendChunk::Tag(tag) if original.is_none() => tag,
        _ => return Err("record type changed".into()),
    };
    let limits = Limits::saved();
    Ok((
        record.len(),
        nbt::write_named(&expected, limits)? == nbt::write_named(&actual, limits)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_symlink_uses_its_target_dimension() {
        let root = std::env::temp_dir().join(format!("native-roundtrip-{}", std::process::id()));
        let dimension = root.join("DIM-1");
        let alias = root.join("nether-copy");
        fs::create_dir_all(&dimension).unwrap();
        std::os::unix::fs::symlink(&dimension, &alias).unwrap();
        let resolved = resolve_dimension(&alias, None);
        fs::remove_dir_all(root).unwrap();
        assert_eq!(resolved.unwrap().1, LevelShape::NETHER);
    }

    #[test]
    fn an_explicit_type_overrides_the_folder_name() {
        let root = std::env::temp_dir().join(format!("roundtrip-copy-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let resolved = resolve_dimension(&root, Some(OsStr::new("the_end")));
        fs::remove_dir(root).unwrap();
        assert_eq!(resolved.unwrap().1, LevelShape::END);
    }

    #[cfg(unix)]
    #[test]
    fn a_full_chunk_roundtrips_without_reopening_the_region() {
        use horizon_world::{DATA_VERSION, compression::Compression, registry::BlockRegistry};

        let root = std::env::temp_dir().join(format!("roundtrip-record-{}", std::process::id()));
        let biome_dir = root.join("data/minecraft/worldgen/biome");
        fs::create_dir_all(&biome_dir).unwrap();
        fs::write(biome_dir.join("plains.json"), "{}").unwrap();
        let biomes = Biomes::load_for_server(&ResourceRoot::directory(root.clone())).unwrap();
        let (registry, _) = BlockRegistry::from_facts_json_bytes(
            br#"{"states":[["minecraft:air",true,false,"",{"id":"minecraft:air"}]],"defaults":{"minecraft:air":0}}"#,
        )
        .unwrap();
        set_block_states(registry.len());
        let shape = LevelShape::OVERWORLD;
        let context = || BackendContext {
            registry: &registry,
            biomes: &biomes,
            tables: None,
            shape,
        };
        let saves = SaveDir::new(root.clone(), shape);
        let path = root.join("region/r.0.0.mca");
        let tag = nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(DATA_VERSION)),
                ("xPos", Tag::Int(1)),
                ("zPos", Tag::Int(2)),
                ("Status", Tag::String("minecraft:full".into())),
            ]),
        };
        let record = ChunkRecord::from_nbt(&tag, Compression::None, 0, Limits::saved()).unwrap();
        let mut writable = RegionFile::open_writable(&path, true).unwrap();
        writable.write(ChunkPos::new(1, 2), &record).unwrap();
        writable.flush().unwrap();
        drop(writable);
        let mut region = RegionFile::open(&path).unwrap();
        fs::remove_dir_all(root).unwrap();

        let engines = codecs().map(|codec| ChunkCodec::new(context(), codec).unwrap());
        let mut counts = codecs().map(|_| Counts::default());
        compare_region(&mut region, &saves, &context(), &engines, &mut counts).unwrap();
        assert_eq!(
            counts.map(|stats| (stats.full, stats.differences)),
            [(1, 0); 3]
        );
    }
}
