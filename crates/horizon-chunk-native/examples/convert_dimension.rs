//! Run only on a copy of a closed world.
use horizon_assets::resource_source::ResourceRoot;
use horizon_chunk_native::convert::{Format, Options, Outcome, convert_dimension, dimension_id};
use horizon_client_lib::{
    Result,
    assets::Assets,
    biome::Biomes,
    chunk::{LevelShape, set_block_states},
    mobs::trial_spawner,
    save::{BackendContext, SaveTables},
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

fn main() -> Result<()> {
    let usage = "usage (on a copy): convert_dimension --resources DIR --dimension DIR --into native|anvil [--shape overworld|nether|end] [--keep-staging]";
    let mut resources = None;
    let mut dimension = None;
    let mut into = None;
    let mut shape = None;
    let mut options = Options::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--resources") if resources.is_none() => {
                resources = Some(PathBuf::from(args.next().ok_or(usage)?));
            }
            Some("--dimension") if dimension.is_none() => {
                dimension = Some(PathBuf::from(args.next().ok_or(usage)?));
            }
            Some("--into") if into.is_none() => {
                into = Some(match args.next().as_deref().and_then(|arg| arg.to_str()) {
                    Some("native") => Format::Native,
                    Some("anvil") => Format::Anvil,
                    _ => return Err(usage.into()),
                });
            }
            Some("--shape") if shape.is_none() => {
                shape = Some(match args.next().as_deref().and_then(|arg| arg.to_str()) {
                    Some("overworld") => LevelShape::OVERWORLD,
                    Some("nether") => LevelShape::NETHER,
                    Some("end") => LevelShape::END,
                    _ => return Err(usage.into()),
                });
            }
            Some("--keep-staging") if !options.keep_staging => options.keep_staging = true,
            _ => return Err(usage.into()),
        }
    }
    let resources = resources.ok_or(usage)?;
    let dimension = dimension.ok_or(usage)?;
    let into = into.ok_or(usage)?;
    let shape = dimension_shape(&dimension, shape)?;
    let assets = load_conversion_assets(&resources)?;
    let registry = &assets.registry;
    set_block_states(registry.len());
    let biomes = Biomes::load_for_server(&ResourceRoot::directory(resources))?;
    let tables = SaveTables::new(&assets);
    let context = BackendContext {
        registry,
        biomes: &biomes,
        tables: Some(&tables),
        shape,
    };
    let start = Instant::now();
    let mut next_update = 0;
    let outcome = convert_dimension(&dimension, into, &context, options, |progress| {
        if progress.done == 0 || progress.done == progress.total || progress.done >= next_update {
            eprintln!("{:?}: {}/{}", progress.phase, progress.done, progress.total);
            next_update = progress.done + 1024;
        }
    })?;
    match outcome {
        Outcome::Converted(report) => {
            println!(
                "{} native chunks, {} NBT chunks, {} entities, {} POI",
                report.native_chunks, report.nbt_chunks, report.entities, report.poi
            );
            println!(
                "{} -> {} bytes in {:.2} s",
                report.bytes_before,
                report.bytes_after,
                start.elapsed().as_secs_f64()
            );
            println!("verified {} records, 0 differences", report.verified());
        }
        Outcome::Recovered => println!("Published the previous run's verified output."),
    }
    Ok(())
}

fn dimension_shape(path: &Path, explicit: Option<LevelShape>) -> Result<LevelShape> {
    let id = dimension_id(path)?;
    let installed = match id.as_deref() {
        Some("minecraft:overworld") => Some(LevelShape::OVERWORLD),
        Some("minecraft:the_nether") => Some(LevelShape::NETHER),
        Some("minecraft:the_end") => Some(LevelShape::END),
        _ => None,
    };
    if let (Some(installed), Some(explicit)) = (installed, explicit)
        && installed != explicit
    {
        return Err("--shape does not match the installed vanilla dimension".into());
    }
    installed
        .or(explicit)
        .ok_or_else(|| "unknown dimension shape; pass --shape overworld|nether|end".into())
}

fn load_conversion_assets(resources: &Path) -> Result<Assets> {
    let assets = Assets::load(resources)?;
    trial_spawner::load_registry(resources);
    Ok(assets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn example_loads_the_trial_spawner_config_registry() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::write(
            root.join("horizon-resources.json"),
            format!(
                r#"{{"data_version":{}}}"#,
                horizon_core::version::DATA_VERSION
            ),
        )
        .unwrap();
        fs::write(
            root.join("facts.json"),
            r#"{"states":[
          ["minecraft:bedrock",false,false,"",{"id":"minecraft:bedrock"}],
          ["minecraft:dirt",false,false,"",{"id":"minecraft:dirt"}],
          ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
          ["minecraft:sand",false,false,"",{"id":"minecraft:sand"}],
          ["minecraft:oak_planks",false,false,"",{"id":"minecraft:oak_planks"}],
          ["minecraft:bricks",false,false,"",{"id":"minecraft:bricks"}]
        ],"defaults":{"minecraft:bedrock":0,"minecraft:dirt":1,"minecraft:stone":2,
                       "minecraft:sand":3,"minecraft:oak_planks":4,"minecraft:bricks":5}}"#,
        )
        .unwrap();
        fs::write(
            root.join("block-tags.json"),
            r#"{
          "minecraft:blocks_motion_in_heightmap":"{\"values\":[]}",
          "minecraft:blocks_motion_in_heightmap_no_leaves":"{\"values\":[]}",
          "minecraft:blocks_fluid_flow":"{\"values\":[]}"
        }"#,
        )
        .unwrap();
        let configs =
            root.join("data/minecraft/trial_spawner/trial_chamber/ranged/poison_skeleton");
        fs::create_dir_all(&configs).unwrap();
        fs::write(configs.join("normal.json"), "{}").unwrap();
        load_conversion_assets(root).unwrap();
        let original = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:trial_spawner",x:1,y:2,z:3,normal_config:"minecraft:trial_chamber/ranged/poison_skeleton/normal"}"#).unwrap().0;
        let (position, entity) = horizon_client_lib::save::decode_block_entity(&original).unwrap();
        let saved = horizon_client_lib::save::block_entity_data(
            position,
            &entity,
            "minecraft:trial_spawner",
            None,
        );
        assert_eq!(saved.get("normal_config"), original.get("normal_config"));
    }

    #[test]
    fn detached_and_custom_dimensions_require_explicit_shape() {
        let directory = tempfile::tempdir().unwrap();
        let detached = directory.path().join("the_nether");
        let world = directory.path().join("world");
        let custom = world.join("dimensions/mod/the_nether");
        fs::create_dir(&detached).unwrap();
        fs::create_dir_all(&custom).unwrap();
        fs::File::create(world.join("level.dat")).unwrap();
        for path in [&detached, &custom] {
            assert!(
                dimension_shape(path, None)
                    .unwrap_err()
                    .to_string()
                    .contains("--shape")
            );
            assert_eq!(
                dimension_shape(path, Some(LevelShape::NETHER)).unwrap(),
                LevelShape::NETHER
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn alias_uses_resolved_dimension_id() {
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("world");
        let nether = world.join("dimensions/minecraft/the_nether");
        let alias = directory.path().join("nether-copy");
        fs::create_dir_all(&nether).unwrap();
        fs::File::create(world.join("level.dat")).unwrap();
        std::os::unix::fs::symlink(nether, &alias).unwrap();
        assert_eq!(dimension_shape(&alias, None).unwrap(), LevelShape::NETHER);
    }

    #[test]
    fn installed_nether_rejects_an_explicit_overworld_shape() {
        let directory = tempfile::tempdir().unwrap();
        let nether = directory.path().join("dimensions/minecraft/the_nether");
        fs::create_dir_all(&nether).unwrap();
        fs::File::create(directory.path().join("level.dat")).unwrap();
        assert!(dimension_shape(&nether, Some(LevelShape::OVERWORLD)).is_err());
        assert_eq!(
            dimension_shape(&nether, Some(LevelShape::NETHER)).unwrap(),
            LevelShape::NETHER
        );
    }
}
