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
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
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

#[test]
#[ignore = "daily"]
fn a_decorating_feature_stages_its_block_entities_with_their_blocks() {
    use horizon_core::nbt::{Compound, Tag};
    struct Cache(bool);
    impl ModFeatureType for Cache {
        fn decode(&self, _: &str) -> Result<Arc<dyn ModFeature>, String> {
            Ok(Arc::new(Cache(self.0)))
        }
    }
    impl ModFeature for Cache {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            at: [i32; 3],
        ) -> Result<bool, String> {
            let chest = world
                .registry()
                .unwrap()
                .default_state("minecraft:chest")
                .unwrap();
            let [x, y, z] = at;
            assert!(world.set_block(at, chest, 2));
            assert_eq!(world.block(at), Some(chest));
            assert_eq!(
                world.height(crate::heightmap::HeightmapType::WorldSurfaceWg, x, z),
                Some(y + 1)
            );
            let payload = || {
                Compound::from([
                    ("id".into(), Tag::String("minecraft:chest".into())),
                    ("CustomName".into(), Tag::String("Buried".into())),
                ])
            };
            assert!(world.block_entity(at, payload()));
            // The ring ends one chunk away. Refused writes don't leak to another region.
            assert!(!world.block_entity([x + 32, y, z], payload()));
            Ok(self.0)
        }
    }
    let center = ChunkPos::new(5, -3);
    for commit in [false, true] {
        let types = ModFeatureTypes::from([(
            "worldgen_test:pillar".to_owned(),
            Arc::new(Cache(commit)) as Arc<dyn ModFeatureType>,
        )]);
        let (chunk, stats) = with_test_types(&types, || decorate(&generator(1), center));
        let caches: Vec<_> = chunk
            .block_entities
            .iter()
            .filter(|(_, data)| {
                data.get(&"CustomName".into()) == Some(&Tag::String("Buried".into()))
            })
            .collect();
        assert_eq!(caches.len(), usize::from(commit), "{stats:?}");
        if let Some(([x, y, z], _)) = caches.first().copied() {
            assert_eq!(chunk.block_name(*x, *y, *z), "minecraft:chest");
        } else {
            assert!((-64..320).all(|y| chunk.block_name(center.x * 16, y, center.z * 16) != "minecraft:chest"));
        }
    }
}

/// `{"type": "worldgen_test:biome_marker"}`: queries the biome at `origin` and places a
/// different block depending on the biome (gold for `minecraft:the_void`, diamond for the
/// configured `target`, emerald for any other biome; nothing if `world.biome` answers `None`).
struct BiomeMarkerType;
struct BiomeMarker {
    target: String,
}
impl ModFeatureType for BiomeMarkerType {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModFeature>, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Ok(Arc::new(BiomeMarker {
            target: value["target"].as_str().unwrap_or("").to_owned(),
        }))
    }
}
impl ModFeature for BiomeMarker {
    fn place(
        &self,
        world: &mut dyn ModFeatureWorld,
        _: &mut dyn ModFeatureRandom,
        origin: [i32; 3],
    ) -> Result<bool, String> {
        let Some(biome) = world.biome(origin) else {
            return Ok(false);
        };
        let block = if biome == "minecraft:the_void" {
            "minecraft:gold_block"
        } else if biome == self.target {
            "minecraft:diamond_block"
        } else {
            "minecraft:emerald_block"
        };
        let state = world
            .registry()
            .and_then(|registry| registry.default_state(block))
            .ok_or_else(|| format!("missing {block}"))?;
        Ok(world.set_block(origin, state, 3))
    }
}

fn biome_marker_generator(
    seed: i64,
    fixed_biome: Option<&str>,
    target: &str,
) -> OverworldGenerator {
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
        "worldgen_test:biome_marker",
        serde_json::json!({
            "type": "worldgen_test:biome_marker",
            "target": target,
        })
        .to_string(),
    );
    ov.set(
        "placed_features",
        "worldgen_test:biome_marker",
        r#"{"feature":"worldgen_test:biome_marker","placement":[{"type":"minecraft:heightmap","heightmap":"WORLD_SURFACE_WG"}]}"#
            .to_owned(),
    );
    let biomes: BTreeMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(root.join("worldgen/biomes.json")).unwrap())
            .unwrap();
    for (name, raw) in &biomes {
        let mut biome: Value = serde_json::from_str(raw).unwrap();
        if let Some(features) = biome["features"].as_array_mut() {
            while features.len() <= 9 {
                features.push(serde_json::json!([]));
            }
            features[9] = serde_json::json!(["worldgen_test:biome_marker"]);
            ov.set("biomes", name, biome.to_string());
        }
    }
    let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let mut generator = preset["dimensions"]["minecraft:overworld"]["generator"].clone();
    let settings: Value =
        serde_json::from_str(&data.settings[generator["settings"].as_str().unwrap()]).unwrap();
    if let Some(biome) = fixed_biome {
        generator["biome_source"] = serde_json::json!({"type": "minecraft:fixed", "biome": biome});
    }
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

/// A mod feature querying `world.biome(origin)` receives the biome the generator chose in both
/// a fixed-biome world and a multi-noise world, placing different blocks accordingly.
#[test]
#[ignore = "daily"]
fn a_mod_feature_queries_the_chosen_biome_in_fixed_and_multi_noise_worlds() {
    let center = ChunkPos::new(5, -3);
    let [x, z] = [center.x * 16, center.z * 16];
    let types = ModFeatureTypes::from([(
        "worldgen_test:biome_marker".to_owned(),
        Arc::new(BiomeMarkerType) as Arc<dyn ModFeatureType>,
    )]);

    // A generator decodes its features while it is built, so the type is registered by then.
    let generator = |fixed_biome, target: &str| {
        with_test_types(&types, || biome_marker_generator(1, fixed_biome, target))
    };

    // Fixed-biome world (`minecraft:the_void`): marker places gold at the corner surface.
    let fixed = generator(Some("minecraft:the_void"), "minecraft:plains");
    let (chunk, _) = with_test_types(&types, || decorate(&fixed, center));
    let marker_y = (-64..320)
        .rev()
        .find(|&y| chunk.block_name(x, y, z) == "minecraft:gold_block");
    assert!(
        marker_y.is_some(),
        "expected gold_block in fixed the_void world"
    );

    // Multi-noise overworld: first determine the biome chosen at the corner surface, then
    // verify the marker places diamond when `target` matches that biome and emerald otherwise.
    let probe_gen = generator(None, "");
    let (probe_chunk, _) = with_test_types(&types, || decorate(&probe_gen, center));
    let surface_y = (-64..320)
        .rev()
        .find(|&y| probe_chunk.block_name(x, y, z) == "minecraft:emerald_block")
        .expect("expected emerald_block in multi-noise world with empty target");
    let chosen_id = probe_chunk.biome_id_at(x, surface_y, z);
    let chosen_name = probe_gen.data().biome_name(chosen_id).to_owned();
    assert_ne!(chosen_name, "minecraft:the_void");

    let targeted = generator(None, &chosen_name);
    let (targeted_chunk, _) = with_test_types(&types, || decorate(&targeted, center));
    assert_eq!(
        targeted_chunk.block_name(x, surface_y, z),
        "minecraft:diamond_block",
        "expected diamond_block when target matches multi-noise biome {chosen_name}"
    );
}

/// A mod feature recording `dimension()` and `seed()` during decoration receives the overworld id
/// in an overworld world and the nether id in a nether world, matching the seed it receives.
#[test]
#[ignore = "daily"]
fn a_mod_feature_reads_dimension_and_seed_during_decoration() {
    use std::sync::Mutex;

    struct RecorderType(Arc<Mutex<Vec<(Option<String>, Option<i64>)>>>);
    struct Recorder(Arc<Mutex<Vec<(Option<String>, Option<i64>)>>>);
    impl ModFeatureType for RecorderType {
        fn decode(&self, _json: &str) -> Result<Arc<dyn ModFeature>, String> {
            Ok(Arc::new(Recorder(self.0.clone())))
        }
    }
    impl ModFeature for Recorder {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            _: [i32; 3],
        ) -> Result<bool, String> {
            let dimension = world.dimension().map(str::to_owned);
            let seed = world.seed();
            self.0.lock().unwrap().push((dimension, seed));
            Ok(true)
        }
    }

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
        "worldgen_test:record_dim",
        r#"{"type":"worldgen_test:record_dim"}"#.to_owned(),
    );
    ov.set(
        "placed_features",
        "worldgen_test:record_dim",
        r#"{"feature":"worldgen_test:record_dim","placement":[]}"#.to_owned(),
    );
    let biomes: BTreeMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(root.join("worldgen/biomes.json")).unwrap())
            .unwrap();
    let mut void: Value = serde_json::from_str(&biomes["minecraft:the_void"]).unwrap();
    void["features"][9] = serde_json::json!(["worldgen_test:record_dim"]);
    ov.set("biomes", "minecraft:the_void", void.to_string());
    let presets: BTreeMap<String, String> = serde_json::from_str(
        &std::fs::read_to_string(root.join("worldgen/world_presets.json")).unwrap(),
    )
    .unwrap();
    let normal: Value = serde_json::from_str(&presets["minecraft:normal"]).unwrap();
    for dimension in ["minecraft:overworld", "minecraft:the_nether"] {
        let mut stem = normal["dimensions"][dimension].clone();
        stem["generator"]["biome_source"] =
            serde_json::json!({"type": "minecraft:fixed", "biome": "minecraft:the_void"});
        ov.set("dimensions", dimension, stem.to_string());
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let types = ModFeatureTypes::from([(
        "worldgen_test:record_dim".to_owned(),
        Arc::new(RecorderType(seen.clone())) as Arc<dyn ModFeatureType>,
    )]);
    let seed = 0x5EED_1234_i64;
    let center = ChunkPos::new(0, 0);
    with_test_types(&types, || {
        let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
        for dimension in ["minecraft:overworld", "minecraft:the_nether"] {
            seen.lock().unwrap().clear();
            let generator = OverworldGenerator::for_world(
                data.clone(),
                seed,
                "minecraft:normal",
                dimension,
                false,
            )
            .unwrap();
            let (_, stats) = decorate(&generator, center);
            assert!(
                !stats.skipped.contains("worldgen_test:record_dim"),
                "{dimension}: {stats:?}"
            );
            let recorded = seen.lock().unwrap().clone();
            assert_eq!(
                recorded,
                vec![(Some(dimension.to_owned()), Some(seed))],
                "{dimension}"
            );
        }
    });
}
