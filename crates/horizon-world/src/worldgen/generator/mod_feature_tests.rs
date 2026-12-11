//! A mod feature type named by a data pack's feature, placed by a biome's decoration step: the
//! chunk decoration a world runs on its worker threads writes the mod's blocks.
use super::super::mod_features::{
    ModFeature, ModFeatureRandom, ModFeatureType, ModFeatureTypes, ModFeatureWorld, with_test_types,
};
use super::super::overrides::WorldgenOverrides;
use super::*;

/// `{"type": "worldgen_test:pillar", "height": h}`: h gold blocks from the surface up, the gold
/// looked up in the placing world's registry.
struct Pillar;
struct Placed {
    height: i32,
}
impl ModFeatureType for Pillar {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModFeature>, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Ok(Arc::new(Placed {
            height: value["height"].as_i64().ok_or("no height")? as i32,
        }))
    }
}
impl ModFeature for Placed {
    fn place(
        &self,
        world: &mut dyn ModFeatureWorld,
        _: &mut dyn ModFeatureRandom,
        [x, y, z]: [i32; 3],
    ) -> Result<bool, String> {
        let gold = world
            .registry()
            .and_then(|registry| registry.default_state("minecraft:gold_block"))
            .ok_or("no gold")?;
        Ok((0..self.height).all(|dy| world.set_block([x, y + dy, z], gold, 3)))
    }
}

/// The void biome over the overworld's terrain, with the pack's pillar in its ninth step, placed
/// once per chunk at the chunk's corner column, on the surface.
fn generator(seed: i64) -> OverworldGenerator {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.3")
        });
    assert!(
        root.join("worldgen/world_presets.json").exists(),
        "no worldgen bundle at {}",
        root.display()
    );
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let mut ov = WorldgenOverrides::default();
    ov.set(
        "features",
        "worldgen_test:gold_pillar",
        r#"{"type":"worldgen_test:pillar","height":5}"#.to_owned(),
    );
    ov.set(
        "placed_features",
        "worldgen_test:gold_pillar",
        r#"{"feature":"worldgen_test:gold_pillar","placement":[{"type":"minecraft:heightmap","heightmap":"WORLD_SURFACE_WG"}]}"#
            .to_owned(),
    );
    let biomes: BTreeMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(root.join("worldgen/biomes.json")).unwrap())
            .unwrap();
    let mut void: Value = serde_json::from_str(&biomes["minecraft:the_void"]).unwrap();
    void["features"][9] = serde_json::json!(["worldgen_test:gold_pillar"]);
    ov.set("biomes", "minecraft:the_void", void.to_string());
    let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let mut generator = preset["dimensions"]["minecraft:overworld"]["generator"].clone();
    let settings: Value =
        serde_json::from_str(&data.settings[generator["settings"].as_str().unwrap()]).unwrap();
    generator["biome_source"] =
        serde_json::json!({"type": "minecraft:fixed", "biome": "minecraft:the_void"});
    generator["settings"] = settings.clone();
    let pipeline = Arc::new(
        Pipeline::new(
            data,
            seed,
            XoroshiroRandom::new(seed),
            &generator,
            &settings,
            false,
            Some((-64, 384)),
            None,
        )
        .unwrap(),
    );
    OverworldGenerator {
        pipeline,
        noise_clamped: None,
        chunk_shaper: None,
    }
}

/// The decorated centre chunk of the 3×3 region around `center`, and the decoration's stats.
fn decorate(generator: &OverworldGenerator, center: ChunkPos) -> (ProtoChunk, DecorateStats) {
    let mut worker = generator.worker();
    let mut region = std::array::from_fn(|i| {
        worker
            .generate_proto(ChunkPos::new(
                center.x + i as i32 % 3 - 1,
                center.z + i as i32 / 3 - 1,
            ))
            .unwrap()
    });
    let stats = worker.decorate(&mut region).unwrap();
    let [_, _, _, _, chunk, ..] = region;
    (chunk, stats)
}

fn gold(chunk: &ProtoChunk) -> Vec<[i32; 3]> {
    let [x0, z0] = [chunk.position().x * 16, chunk.position().z * 16];
    let mut found = Vec::new();
    for x in x0..x0 + 16 {
        for z in z0..z0 + 16 {
            for y in -64..320 {
                if chunk.block_name(x, y, z) == "minecraft:gold_block" {
                    found.push([x, y, z]);
                }
            }
        }
    }
    found
}

/// With the mod's type registered, the pack's feature decodes and the biome's step places five
/// gold blocks on the surface of the chunk's corner column; without it, the same pack's feature
/// is an unsupported root and places nothing, as before.
#[test]
#[ignore = "daily"]
fn a_biome_step_places_a_pack_feature_of_a_mod_type() {
    let center = ChunkPos::new(5, -3);
    let types = ModFeatureTypes::from([(
        "worldgen_test:pillar".to_owned(),
        Arc::new(Pillar) as Arc<dyn ModFeatureType>,
    )]);
    let (chunk, stats) = with_test_types(&types, || decorate(&generator(1), center));
    let found = gold(&chunk);
    let [x, z] = [center.x * 16, center.z * 16];
    let surface = (-64..320)
        .rev()
        .find(|&y| !found.contains(&[x, y, z]) && chunk.block_name(x, y, z) != "minecraft:air")
        .unwrap()
        + 1;
    assert_eq!(
        found,
        (0..5).map(|dy| [x, surface + dy, z]).collect::<Vec<_>>(),
        "{stats:?}"
    );
    assert!(
        !stats.skipped.contains("worldgen_test:gold_pillar"),
        "{stats:?}"
    );

    let (chunk, stats) = decorate(&generator(1), center);
    assert!(gold(&chunk).is_empty());
    assert!(
        stats.skipped.contains("worldgen_test:gold_pillar"),
        "{stats:?}"
    );
}
