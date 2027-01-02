use super::super::biome_chunk::BiomeRegion;
use super::super::biome_chunks::CACHE_LIMIT;
pub(super) use super::synthetic_tests::build_synthetic_reuse_data;
use super::*;
use std::collections::HashMap;
#[test]
fn out_from_origin_preserves_order_and_handles_extreme_positive_steps() {
    assert_eq!(out_from_origin(4, 0, 8, 2), [4, 6, 2, 8, 0]);
    assert_eq!(out_from_origin(0, 0, 8, 3), [0, 3, 6]);
    assert_eq!(out_from_origin(8, 0, 8, 3), [8, 5, 2]);
    for (lower, upper) in [(-63, 320), (1, 256)] {
        for origin in [i32::MIN, 64, i32::MAX] {
            assert_eq!(
                out_from_origin(origin, lower, upper, i32::MAX),
                [origin.clamp(lower, upper)]
            );
        }
    }
    assert_eq!(
        out_from_origin(0, i32::MIN, i32::MAX, i32::MAX),
        [0, i32::MAX, -i32::MAX]
    );
    assert!(std::panic::catch_unwind(|| out_from_origin(0, 0, 8, 0)).is_err());
    assert!(std::panic::catch_unwind(|| out_from_origin(0, 8, 0, 1)).is_err());
}

#[test]
fn settings_default_states_read_the_26_3_block_state_form() {
    let facts = br#"{"states": [
        ["minecraft:stone", false, false, "x", "minecraft:stone"],
        ["minecraft:jigsaw", false, false, "x", {"id": "minecraft:jigsaw", "properties": {"orientation": "north_up"}}],
        ["minecraft:jigsaw", false, false, "x", {"id": "minecraft:jigsaw", "properties": {"orientation": "down_north"}}]
    ], "defaults": {"minecraft:stone": 0, "minecraft:jigsaw": 1}}"#;
    let (registry, _) = BlockRegistry::from_facts_json_bytes(facts).unwrap();
    let codec = crate::registry::BlockStateJsonCodec::new(&registry, Default::default()).unwrap();
    let read = |raw: Value| state(&codec, &raw).map(|id| id.0);
    assert_eq!(read(Value::from("minecraft:stone")).unwrap(), 0);
    assert_eq!(
        read(serde_json::json!({"id": "minecraft:jigsaw", "properties": {"orientation": "down_north"}}))
            .unwrap(),
        2
    );
    assert_eq!(
        read(serde_json::json!({"id": "minecraft:jigsaw"})).unwrap(),
        1
    );
    assert!(read(serde_json::json!({"properties": {}})).is_err());
}
#[test]
fn pack_tags_join_the_prepared_ones_and_broken_ones_are_dropped() {
    let raw = BTreeMap::from([(
        "minecraft:hill".to_owned(),
        r#"{"values":["minecraft:a"]}"#.to_owned(),
    )]);
    let known = |id: &str| id != "minecraft:gone";
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "biome_tags",
        "minecraft:hill",
        "file/p",
        r#"{"values":["minecraft:b"]}"#.into(),
    );
    ov.add_tag(
        "biome_tags",
        "p:broken",
        "file/p",
        r#"{"values":["minecraft:gone"]}"#.into(),
    );
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &ov, "biome_tags", &mut dropped, known).unwrap();
    assert_eq!(tags["minecraft:hill"], ["minecraft:a", "minecraft:b"]);
    assert!(!tags.contains_key("p:broken"));
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert!(dropped[0].contains("p:broken"));
    // Without packs the prepared tags must all resolve.
    let broken = BTreeMap::from([(
        "p:broken".to_owned(),
        r#"{"values":["minecraft:gone"]}"#.to_owned(),
    )]);
    let none = WorldgenOverrides::default();
    assert!(build_tags(&broken, &none, "biome_tags", &mut dropped, known).is_err());
}
#[test]
fn colliding_pack_biome_tags_resolve_without_losing_missing_references() {
    let mut ov = WorldgenOverrides::default();
    let mut references = Vec::new();
    // `an` and `c0` have the same Java hash. Eleven distinct combinations
    // force a tree bin both for the tags and for the parent's dependencies.
    for mask in 0..11 {
        let suffix: String = (0..4)
            .map(|bit| if mask & (1 << bit) == 0 { "an" } else { "c0" })
            .collect();
        let id = format!("p:{suffix}");
        ov.add_tag(
            "biome_tags",
            &id,
            "file/p",
            format!(r#"{{"values":["p:biome{mask}"]}}"#),
        );
        references.push(format!("#{id}"));
    }
    ov.add_tag(
        "biome_tags",
        "p:all",
        "file/p",
        serde_json::json!({"values": references}).to_string(),
    );
    ov.add_tag(
        "biome_tags",
        "p:broken",
        "file/p",
        r##"{"values":["#p:missing"]}"##.into(),
    );
    let mut dropped = Vec::new();
    let tags = build_tags(&BTreeMap::new(), &ov, "biome_tags", &mut dropped, |_| true).unwrap();
    let expected: Vec<_> = (0..11).map(|i| format!("p:biome{i}")).collect();
    assert_eq!(tags["p:all"], expected);
    assert!(!tags.contains_key("p:broken"));
    assert_eq!(dropped.len(), 1);
    assert!(dropped[0].contains("p:missing"));
}
/// A pack's filter may hide a tag another one names: that one is dropped, and the world loads.
#[test]
fn a_tag_naming_one_a_pack_hides_is_dropped() {
    let raw = BTreeMap::from([
        ("c:stones".to_owned(), r#"{"values":["a"]}"#.to_owned()),
        (
            "p:uses".to_owned(),
            r##"{"values":["#c:stones"]}"##.to_owned(),
        ),
        ("p:own".to_owned(), r#"{"values":["a"]}"#.to_owned()),
    ]);
    let meta = serde_json::json!({"filter": {"block": [{"namespace": "c"}]}});
    let filter = crate::pack_filter::PackFilter::from_meta("file/p", &meta).unwrap();
    let mut ov = WorldgenOverrides::default();
    ov.hide_mod_terrain(&filter, "block_tags", raw.keys());
    let mut dropped = Vec::new();
    let raw = ov.apply("block_tags", raw);
    let tags = build_tags(&raw, &ov, "block_tags", &mut dropped, |_| true).unwrap();
    assert_eq!(tags.keys().collect::<Vec<_>>(), ["p:own"]);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
}
#[test]
fn malformed_pack_block_tag_layers_are_skipped_without_clearing_valid_ones() {
    let raw = BTreeMap::from([
        (
            "minecraft:valid".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        ),
        (
            "minecraft:target".to_owned(),
            r#"{"values":["minecraft:x"]}"#.to_owned(),
        ),
    ]);
    let known = |id: &str| id != "minecraft:gone";
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "block_tags",
        "minecraft:valid",
        "file/p",
        r#"{"values":["minecraft:b"]}"#.into(),
    );
    ov.add_tag(
        "block_tags",
        "minecraft:target",
        "file/p",
        r#"{"replace":true,"values":[false]}"#.into(),
    );
    ov.add_tag(
        "block_tags",
        "p:broken",
        "file/p",
        r#"{"values":["minecraft:gone"]}"#.into(),
    );
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &ov, "block_tags", &mut dropped, known).unwrap();
    assert_eq!(tags["minecraft:valid"], ["minecraft:a", "minecraft:b"]);
    // The skipped replace layer cleared nothing.
    assert_eq!(tags["minecraft:target"], ["minecraft:x"]);
    // The unresolved tag is omitted on its own; its siblings built.
    assert!(!tags.contains_key("p:broken"));
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    assert!(
        dropped
            .iter()
            .any(|w| w.contains("file/p") && w.contains("minecraft:target")),
        "{dropped:?}"
    );
    assert!(
        dropped.iter().any(|w| w.contains("p:broken")),
        "{dropped:?}"
    );
}
#[test]
fn malformed_prepared_biome_tags_are_skipped_and_valid_ones_still_load() {
    let raw = BTreeMap::from([
        (
            "minecraft:valid".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        ),
        // Not JSON at all: skipped, and no tag is left behind.
        ("minecraft:broken_json".to_owned(), "{".to_owned()),
        // Valid JSON whose file codec rejects it: skipped, leaving the
        // empty tag the loader created before decoding.
        (
            "minecraft:broken_codec".to_owned(),
            r#"{"values":[false]}"#.to_owned(),
        ),
    ]);
    let none = WorldgenOverrides::default();
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &none, "biome_tags", &mut dropped, |_| true).unwrap();
    assert_eq!(tags["minecraft:valid"], ["minecraft:a"]);
    assert!(!tags.contains_key("minecraft:broken_json"), "{tags:?}");
    assert!(tags["minecraft:broken_codec"].is_empty(), "{tags:?}");
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    for id in ["minecraft:broken_json", "minecraft:broken_codec"] {
        assert!(
            dropped
                .iter()
                .any(|w| w.contains(id) && w.contains("vanilla")),
            "{dropped:?}"
        );
    }
    // A skipped file a sibling tag requires still trips the no-packs
    // unresolved check, naming the tag that cannot resolve.
    let referencing = BTreeMap::from([
        (
            "minecraft:uses".to_owned(),
            r##"{"values":["#minecraft:broken_json"]}"##.to_owned(),
        ),
        ("minecraft:broken_json".to_owned(), "{".to_owned()),
    ]);
    let error = build_tags(&referencing, &none, "biome_tags", &mut Vec::new(), |_| true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unresolved tag entries"), "{error}");
    assert!(error.contains("minecraft:uses"), "{error}");
}
#[test]
fn malformed_pack_biome_tag_layers_are_skipped_without_clearing_valid_ones() {
    let raw = BTreeMap::from([
        (
            "minecraft:valid".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        ),
        (
            "minecraft:target".to_owned(),
            r#"{"values":["minecraft:x"]}"#.to_owned(),
        ),
    ]);
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "biome_tags",
        "minecraft:valid",
        "file/p",
        r#"{"values":["minecraft:b"]}"#.into(),
    );
    ov.add_tag(
        "biome_tags",
        "minecraft:target",
        "file/p",
        r#"{"replace":true,"values":[false]}"#.into(),
    );
    ov.add_tag("biome_tags", "p:broken_json", "file/p", "{".into());
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &ov, "biome_tags", &mut dropped, |_| true).unwrap();
    assert_eq!(tags["minecraft:valid"], ["minecraft:a", "minecraft:b"]);
    // The skipped replace layer cleared nothing.
    assert_eq!(tags["minecraft:target"], ["minecraft:x"]);
    assert!(!tags.contains_key("p:broken_json"), "{tags:?}");
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    for id in ["minecraft:target", "p:broken_json"] {
        assert!(
            dropped
                .iter()
                .any(|w| w.contains(id) && w.contains("file/p")),
            "{dropped:?}"
        );
    }
}

/// A worldgen fluid tag binds against every registered fluid, not the five
/// vanilla ids: a registered mod fluid (source and flowing) survives
/// `GeneratorData` loading intact, an unregistered id is dropped with the
/// tag builder's warning, and vanilla fluids still resolve.
#[test]
fn a_worldgen_fluid_tag_binds_against_registered_fluids() {
    crate::fluid::register_mod_fluid(crate::fluid::ModFluidType {
        id: "fluidtag:oil".into(),
        flowing_id: "fluidtag:flowing_oil".into(),
        bucket: None,
        entities: None,
        rules: crate::fluid::ModFluidRules {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            converts_to_source: true,
        },
    })
    .expect("register test mod fluid");

    let dir = TempDirGuard::create("horizon-wg-fluid-tags");
    let block_specs: [(&str, bool, bool); 6] = [
        ("minecraft:air", true, false),
        ("minecraft:stone", false, false),
        ("minecraft:grass_block", false, false),
        ("minecraft:mycelium", false, false),
        ("minecraft:dirt", false, false),
        ("minecraft:bedrock", false, false),
    ];
    let states_json: Vec<Value> = block_specs
        .iter()
        .map(|&(name, air, fluid)| serde_json::json!([name, air, fluid, "x", name]))
        .collect();
    let defaults_json: serde_json::Map<String, Value> = block_specs
        .iter()
        .enumerate()
        .map(|(i, &(name, _, _))| (name.to_owned(), Value::from(i)))
        .collect();
    let facts_bytes = serde_json::to_vec(&serde_json::json!({
        "states": states_json,
        "defaults": defaults_json,
    }))
    .expect("serialize synthetic block facts");
    let (registry, _) =
        BlockRegistry::from_facts_json_bytes(&facts_bytes).expect("build block registry");
    let registry: &'static BlockRegistry = Box::leak(Box::new(registry));

    let flags: Vec<(bool, bool)> = block_specs
        .iter()
        .map(|&(_, air, fluid)| (air, fluid))
        .collect();
    dir.write_json("block_flags.json", &serde_json::json!(flags));
    dir.write_bundle(
        "block_tags.json",
        &[
            (
                "minecraft:blocks_motion_in_heightmap",
                serde_json::json!({"values": ["minecraft:stone"]}),
            ),
            (
                "minecraft:blocks_motion_in_heightmap_no_leaves",
                serde_json::json!({"values": ["minecraft:stone"]}),
            ),
            (
                "minecraft:uncarvable",
                serde_json::json!({"values": ["minecraft:bedrock"]}),
            ),
        ],
    );
    dir.write_bundle("biome_tags.json", &[]);
    dir.write_bundle("conditions.json", &[]);
    dir.write_bundle("carvers.json", &[]);
    dir.write_bundle("noises.json", &[]);
    dir.write_bundle("densities.json", &[]);
    dir.write_bundle("rules.json", &[]);
    dir.write_bundle("settings.json", &[]);
    dir.write_bundle("world_presets.json", &[]);
    dir.write_bundle("features.json", &[]);
    dir.write_bundle("placed_features.json", &[]);
    dir.write_bundle(
        "biomes.json",
        &[(
            "test:one",
            serde_json::json!({
                "temperature": 0.5,
                "downfall": 0.5,
                "has_precipitation": true,
                "carvers": []
            }),
        )],
    );
    dir.write_bundle(
        "fluid_tags.json",
        &[
            (
                "test:all_fluids",
                serde_json::json!({
                    "values": [
                        "minecraft:water",
                        "fluidtag:oil",
                        "fluidtag:flowing_oil"
                    ]
                }),
            ),
            (
                "test:gone_fluids",
                serde_json::json!({"values": ["fluidtag:gone"]}),
            ),
        ],
    );

    // A pack fluid tag makes the builder drop (not fail on) the
    // unregistered entry, leaving the warning this load reports.
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "fluid_tags",
        "test:extra",
        "file/p",
        r#"{"values":["minecraft:lava"]}"#.into(),
    );
    let data = GeneratorData::load_with(dir.path(), registry, &ov).expect("load synthetic data");

    let resources = data.feature_resources.as_ref().expect("feature resources");
    assert_eq!(
        resources.fluid_tags["test:all_fluids"],
        ["minecraft:water", "fluidtag:oil", "fluidtag:flowing_oil"]
    );
    assert_eq!(resources.fluid_tags["test:extra"], ["minecraft:lava"]);
    assert!(!resources.fluid_tags.contains_key("test:gone_fluids"));
    assert!(
        data.warnings()
            .iter()
            .any(|w| w.contains("fluid_tags") && w.contains("fluidtag:gone")),
        "{:?}",
        data.warnings()
    );
}
/// A pack's level on a generator nobody registered: opening it is an
/// error for the caller to report, and the noise levels still build.
#[test]
#[ignore = "daily"]
fn a_level_stem_naming_an_unknown_generator_is_an_error() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let mut ov = WorldgenOverrides::default();
    ov.set(
        overrides::DIMENSIONS,
        "test:gone",
        r#"{"type":"minecraft:overworld","generator":{"type":"test:gone"}}"#.to_owned(),
    );
    let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
    let open = |dimension| {
        OverworldGenerator::for_world(data.clone(), 0, "minecraft:normal", dimension, false)
    };
    let error = open("test:gone").err().expect("no such generator");
    assert!(
        error
            .to_string()
            .contains("test:gone's generator test:gone is neither")
    );
    assert!(open("minecraft:overworld").is_ok());
}
#[test]
#[ignore = "daily"]
fn a_pack_level_stem_names_taller_noise_which_clamps_to_the_build_height() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let dir = root.join("worldgen");
    let vanilla = GeneratorData::load(&dir, registry).unwrap();
    let mut settings: Value =
        serde_json::from_str(&vanilla.settings["minecraft:overworld"]).unwrap();
    settings["noise"]["height"] = 2096.into();
    let preset: Value = serde_json::from_str(&vanilla.world_presets["minecraft:normal"]).unwrap();
    let mut stem = preset["dimensions"]["minecraft:overworld"].clone();
    stem["generator"]["settings"] = "horizon:tall".into();
    let mut ov = WorldgenOverrides::default();
    ov.set("settings", "horizon:tall", settings.to_string());
    ov.set(
        overrides::DIMENSIONS,
        "minecraft:overworld",
        stem.to_string(),
    );
    let packed = GeneratorData::load_with(&dir, registry, &ov).unwrap();
    assert!(packed.warnings().is_empty(), "{:?}", packed.warnings());
    let (asked, kept) = OverworldGenerator::new(packed, 0)
        .unwrap()
        .noise_clamped()
        .expect("the pack's noise reaches past the build height");
    assert_eq!((asked.min_y, asked.height), (-64, 2096));
    assert_eq!((kept.min_y, kept.height), (-64, 384));
    let plain = OverworldGenerator::new(vanilla, 0).unwrap();
    assert!(plain.noise_clamped().is_none());
}
/// `NoiseBasedChunkGenerator.getBaseHeight` falls back to the level's minimum Y: the
/// floating islands' noise (from Y 0) in the Overworld's range (from Y -64), with a density
/// that leaves every column air, answers -64 (#20696).
#[test]
#[ignore = "daily"]
fn an_empty_noise_column_above_the_level_floor_has_the_level_min_y_as_base_height() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let mut settings: Value =
        serde_json::from_str(&data.settings["minecraft:floating_islands"]).unwrap();
    assert_eq!(settings["noise"]["min_y"], 0);
    settings["noise_router"]["final_density"] = (-1.0).into();
    let pipeline = Arc::new(
        Pipeline::new(
            data,
            12345,
            XoroshiroRandom::new(12345),
            &preset["dimensions"]["minecraft:overworld"]["generator"],
            &settings,
            false,
            Some((-64, 384)),
            None,
        )
        .unwrap(),
    );
    let generator = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let mut worker = generator.worker();
    for kind in [HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg] {
        assert_eq!(pipeline.base_height(&mut worker.state, 8, 8, kind), -64);
    }
}
#[test]
#[ignore = "daily"]
fn end_identity_surface_matches_normal_surface_and_rejects_custom_rules() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let settings: Value = serde_json::from_str(&data.settings["minecraft:end"]).unwrap();
    let mut pipeline = Pipeline::new(
        data.clone(),
        12345,
        LegacyRandom::new(12345),
        &preset["dimensions"]["minecraft:the_end"]["generator"],
        &settings,
        false,
        None,
        None,
    )
    .unwrap();
    let mut worker = OverworldGenerator::for_world(
        data.clone(),
        12345,
        "minecraft:normal",
        "minecraft:the_end",
        false,
    )
    .unwrap()
    .worker();
    // Packed as saves are, which drops the order the blocks joined the palette in.
    let saved = |terrain: &TerrainChunk<_>, section| {
        let tag = terrain.section(section).unwrap().to_nbt().unwrap();
        crate::chunk::PalettedContainer::from_nbt(&tag, 4096, 4)
            .unwrap()
            .to_nbt()
    };
    assert!(pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    for pos in [
        ChunkPos::new(0, 0),
        ChunkPos::new(128, 128),
        ChunkPos::new(-128, 192),
        ChunkPos::new(1_875_000, -1_875_000),
    ] {
        let actual = pipeline.generate(&mut worker.state, pos).unwrap();
        let rule = pipeline.rule.clone();
        // A singleton sequence evaluates the same block rule through the full surface path.
        pipeline.rule = MaterialRule::Sequence(vec![rule.clone()]);
        assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
        let expected = pipeline.generate(&mut worker.state, pos).unwrap();
        pipeline.rule = rule;
        assert_eq!(
            actual.terrain.generation_stage(),
            expected.terrain.generation_stage()
        );
        for section in 0..actual.terrain.height() as usize / 16 {
            assert_eq!(
                saved(&actual.terrain, section),
                saved(&expected.terrain, section)
            );
        }
        for kind in HeightmapType::ALL {
            assert_eq!(
                actual.terrain.heightmap(kind).map(|m| m.raw_data()),
                expected.terrain.heightmap(kind).map(|m| m.raw_data())
            );
        }
        assert_eq!(
            actual.terrain.postprocessing(),
            expected.terrain.postprocessing()
        );
        assert_eq!(
            actual.terrain.block_ticks().pack(0),
            expected.terrain.block_ticks().pack(0)
        );
        assert_eq!(
            actual.terrain.fluid_ticks().pack(0),
            expected.terrain.fluid_ticks().pack(0)
        );
        assert_eq!(actual.block_entities, expected.block_entities);
        assert_eq!(actual.entities, expected.entities);
        assert_eq!(actual.structures(), expected.structures());
    }
    assert!(!pipeline.identity_end_surface(ChunkPos::new(i32::MAX, 0)));
    let old_rule = pipeline.rule.clone();
    pipeline.rule = MaterialRule::Block(registry.default_state("minecraft:stone").unwrap());
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    pipeline.rule = old_rule;
    let old_fluid = pipeline.settings.default_fluid;
    pipeline.settings.default_fluid = registry.default_state("minecraft:stone").unwrap();
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    pipeline.settings.default_fluid = old_fluid;
    let old_source = std::mem::replace(
        &mut pipeline.source,
        ResolvedBiomeSource::Fixed(super::super::biome_source::FixedBiomeSource {
            biome: "minecraft:the_end".into(),
        }),
    );
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    pipeline.source = old_source;
    pipeline.aquifer = Some(std::array::from_fn(|_| {
        pipeline.router.get(RouterField::Erosion).clone()
    }));
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
}

#[test]
#[ignore = "daily"]
fn uniform_surface_biomes_preserve_zoom_and_missing_corner_errors() {
    use super::super::biome_chunk::BiomeChunk;
    use std::convert::Infallible;

    for pos in [
        ChunkPos::new(0, 0),
        ChunkPos::new(-17, 23),
        ChunkPos::new(i32::MIN >> 4, i32::MAX >> 4),
    ] {
        for seed in [0, -1, i64::MIN] {
            for mixed in [false, true] {
                let mut chunks = Vec::new();
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let mut chunk = BiomeChunk::new(
                            ChunkPos::new(pos.x + dx, pos.z + dz),
                            -64,
                            128,
                            BiomeId(7),
                        )
                        .unwrap();
                        chunk
                            .fill(-64, 63, |[x, y, z]| {
                                Ok::<_, Infallible>(if mixed {
                                    BiomeId(
                                        (x.div_euclid(3) + y.div_euclid(4) + z.div_euclid(2))
                                            .rem_euclid(5)
                                            as u32,
                                    )
                                } else {
                                    BiomeId(7)
                                })
                            })
                            .unwrap();
                        chunks.push(chunk);
                    }
                }
                let region = BiomeRegion::new(chunks, seed).unwrap();
                let mut cache = UniformSurfaceBiomes::new(pos, -64, 128);
                let mut hits = 0;
                for x in 0..16 {
                    for z in 0..16 {
                        // Include clamped Y, out-of-cache Y, and revisit each
                        // cached proof in the ordinary descending traversal.
                        for y in (-70..70).rev() {
                            let p = BlockPos::new(pos.x * 16 + x, y, pos.z * 16 + z);
                            let shortcut = cache.get(&region, p);
                            hits += usize::from(shortcut.is_some());
                            let actual = shortcut.map_or_else(|| region.biome(p).copied(), Ok);
                            assert_eq!(actual, region.biome(p).copied());
                        }
                    }
                }
                if !mixed && pos.x != i32::MIN >> 4 {
                    assert!(hits > 0);
                }
            }
        }
    }

    // Some unselected corners are missing. Probing them must neither invent
    // an error nor hide the original selected-corner error.
    let pos = ChunkPos::new(0, 0);
    let region =
        BiomeRegion::new(vec![BiomeChunk::new(pos, 0, 16, BiomeId(7)).unwrap()], -1).unwrap();
    let mut cache = UniformSurfaceBiomes::new(pos, 0, 16);
    let mut successes = 0;
    let mut failures = 0;
    for x in -2..18 {
        for z in -2..18 {
            let p = BlockPos::new(x, 7, z);
            let actual = cache
                .get(&region, p)
                .map_or_else(|| region.biome(p).copied(), Ok);
            assert_eq!(actual, region.biome(p).copied());
            successes += usize::from(actual.is_ok());
            failures += usize::from(actual.is_err());
        }
    }
    assert!(successes > 0 && failures > 0);
}

/// `SurfaceBiomeRegion::new` rejects neighbor chunks whose `(min_y, height)`
/// differs from the center chunk (as old-world `old_biomes` can produce) or
/// whose coordinates do not match their 3x3 slot, matching `BiomeRegion::new`.
/// For accepted neighborhoods, `SurfaceBiomeRegion` and `UniformSurfaceBiomes`
/// agree with `BiomeRegion` at every quart and block.
#[test]
fn surface_biome_region_rejects_mismatched_neighbor_ranges_and_matches_biome_region() {
    use std::convert::Infallible;

    let center = ChunkPos::new(-3, 5);
    let zoom = BiomeZoom::new(obfuscate_seed(42));
    let make_grid = |override_slot: Option<(usize, ChunkPos, i32, i32)>| {
        let mut slots: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in slots.iter_mut().enumerate() {
            let (pos, min_y, height) = match override_slot {
                Some((target, p, min_y, height)) if target == i => (p, min_y, height),
                _ => (
                    ChunkPos::new(center.x + (i % 3) as i32 - 1, center.z + (i / 3) as i32 - 1),
                    -64,
                    128,
                ),
            };
            let mut chunk = BiomeChunk::new(pos, min_y, height, BiomeId(0)).unwrap();
            chunk
                .fill(min_y, min_y + height - 1, |[qx, qy, qz]| {
                    Ok::<_, Infallible>(BiomeId(
                        (qx.wrapping_mul(3) + qy.wrapping_mul(7) + qz.wrapping_mul(5))
                            .rem_euclid(11) as u32,
                    ))
                })
                .unwrap();
            *slot = Some(Arc::new(chunk));
        }
        slots.map(Option::unwrap)
    };

    // Neighbor with different min_y (e.g. pre-1.18 old chunk starting at y = 0).
    let diff_min = make_grid(Some((0, ChunkPos::new(center.x - 1, center.z - 1), 0, 128)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, diff_min, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Neighbor with different height (same min_y, taller or shorter build height).
    let diff_height = make_grid(Some((5, ChunkPos::new(center.x + 1, center.z), -64, 64)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, diff_height, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Neighbor with both min_y and height differing (0..256 next to -64..64).
    let old_range = make_grid(Some((8, ChunkPos::new(center.x + 1, center.z + 1), 0, 256)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, old_range, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Neighbor placed in the wrong slot (duplicate center position).
    let misplaced = make_grid(Some((1, center, -64, 128)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, misplaced, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Matching 3x3 neighborhood agrees with BiomeRegion and UniformSurfaceBiomes
    // across every quart (including neighbor chunks and clamped Y) and every block.
    let valid = make_grid(None);
    let reference = BiomeRegion::new(
        valid.iter().map(|chunk| (**chunk).clone()).collect(),
        obfuscate_seed(42),
    )
    .unwrap();
    let region = SurfaceBiomeRegion::new(center, valid, zoom).unwrap();
    let mut cache = UniformSurfaceBiomes::new(center, -64, 128);
    for qx in (center.x - 1) * 4..(center.x + 2) * 4 {
        for qz in (center.z - 1) * 4..(center.z + 2) * 4 {
            for qy in -20..20 {
                assert_eq!(
                    region.noise_biome([qx, qy, qz]),
                    reference.noise_biome([qx, qy, qz]).ok().copied()
                );
            }
        }
    }
    for x in 0..16 {
        for z in 0..16 {
            for y in (-70..70).rev() {
                let p = BlockPos::new(center.x * 16 + x, y, center.z * 16 + z);
                let expected = *reference.biome(p).unwrap();
                assert_eq!(region.biome(p), Some(expected));
                let cached = cache.get(&region, p).or_else(|| region.biome(p));
                assert_eq!(cached, Some(expected));
            }
        }
    }
}

/// Reduced far detail paints only the top two blocks of a wide column
/// (`material_depth`). Vanilla's surface rules reach eight blocks down, so
/// Full detail layers dirt under grass; a tile 256 blocks across draws at
/// most a block or two of each column's face, so Reduced leaves the rest as
/// the default block. The second half of this test samples the same tile at
/// Full detail to prove the first half is discriminating, not vacuous.
#[test]
#[ignore = "daily"]
fn reduced_far_detail_paints_only_the_top_of_a_wide_column() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let generator = OverworldGenerator::without_structures(data, 1234).expect("generator");
    let mut worker = generator.worker();
    // The block a column holds at `y`, where its spans cover it.
    let at = |spans: &[(i32, i32, BlockStateId)], y: i32| {
        spans
            .iter()
            .find(|&&(low, high, _)| low <= y && y < high)
            .map(|&(_, _, state)| state)
    };
    // Two depths inside the eight vanilla rules reach, both below the two
    // Reduced keeps. Only columns whose spans cover both are compared, so a
    // cave or an overhang between them is never read as a painted layer.
    let layered = |grid: &[LodColumn]| {
        let mut compared = 0;
        let mut differing = 0;
        for (surface, spans) in grid {
            let Some(surface) = surface else { continue };
            let (Some(shallow), Some(deep)) =
                (at(spans, surface.height - 4), at(spans, surface.height - 8))
            else {
                continue;
            };
            compared += 1;
            differing += usize::from(shallow != deep);
        }
        (compared, differing)
    };
    // 16 columns 16 blocks apart: a level 4 tile, which the gate covers.
    let (compared, differing) = layered(&worker.lod_grid(0, 0, 16, 16, true).expect("reduced"));
    assert!(compared > 64, "only {compared} columns to compare");
    assert_eq!(
        differing, 0,
        "{differing} of {compared} reduced columns still carry a painted layer below depth 2"
    );
    let (compared, differing) = layered(&worker.lod_grid(0, 0, 16, 16, false).expect("full"));
    assert!(compared > 64, "only {compared} columns to compare");
    assert!(
        differing > 0,
        "Full detail painted no layer below depth 2 either, so the check above proves nothing"
    );
}
#[test]
#[ignore = "daily"]
fn far_surface_matches_undecorated_land_and_keeps_end_void() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let generator = OverworldGenerator::without_structures(data.clone(), 1234).expect("generator");
    let mut worker = generator.worker();
    let sample = worker.surface_sample(0, 0).expect("land");
    let (column_surface, spans) = worker.surface_column(0, 0);
    let column_surface = column_surface.expect("column land");
    assert_eq!(column_surface.height, sample.height);
    assert_eq!(column_surface.state, sample.state);
    assert_eq!(column_surface.water, sample.water);
    assert_eq!(column_surface.biome, sample.biome);
    assert!(spans.iter().all(|&(min, max, state)| {
        min < max && !generator.data().block_states().get(state).is_air()
    }));
    assert!(spans.windows(2).all(|pair| {
        pair[1].1 <= pair[0].0 && (pair[1].1 != pair[0].0 || pair[1].2 != pair[0].2)
    }));
    assert!(spans.iter().any(|&(min, max, state)| {
        min < sample.height && sample.height - 1 < max && state == sample.state
    }));
    assert!(sample.water.is_some_and(|(height, state)| {
        spans
            .iter()
            .any(|&(min, max, block)| min < height && height - 1 < max && block == state)
    }));
    let chunk = worker.generate_proto(ChunkPos::new(0, 0)).expect("terrain");
    assert_eq!(
        sample.water.map_or(sample.height, |(height, _)| height),
        chunk.surface_height(0, 0)
    );
    assert_eq!(sample.state, chunk.block(0, sample.height - 1, 0));
    assert!(
        sample.water.is_some(),
        "fixture includes underwater terrain"
    );
    let started = std::time::Instant::now();
    let mut exact = Vec::new();
    for z in 0..8 {
        for x in 0..8 {
            exact.push(worker.surface_column(-1024 + x * 32, z * 32));
        }
    }
    let dense_time = started.elapsed();
    let started = std::time::Instant::now();
    let direct = worker.lod_grid(-1024, 0, 32, 8, false).unwrap();
    for z in 0..8 {
        for x in 0..8 {
            let wx = -1024 + x * 32;
            let wz = z * 32;
            let (surface, spans) = &direct[(z * 8 + x) as usize];
            let expected = exact[(z * 8 + x) as usize].0;
            if let (Some(surface), Some(expected)) = (surface, expected) {
                assert!(
                    (surface.height - expected.height).abs() <= 32,
                    "coarse height exceeds its vertical resolution at {wx} {wz}: {} vs {}",
                    surface.height,
                    expected.height
                );
                assert!(spans.iter().any(|&(min, max, state)| min < surface.height
                    && surface.height - 1 < max
                    && state == surface.state));
            }
            assert!(spans.iter().all(|&(min, max, _)| min < max));
            assert!(spans.windows(2).all(|pair| pair[1].1 <= pair[0].0));
        }
    }
    eprintln!(
        "64 far columns: dense={dense_time:?}, direct32={:?}",
        started.elapsed()
    );
    let end =
        OverworldGenerator::for_dimension(data, 1234, "minecraft:normal", "minecraft:the_end")
            .expect("End generator");
    let mut worker = end.worker();
    assert!(worker.surface_sample(0, 0).is_some());
    assert!(worker.surface_sample(256, 0).is_none());
    let (surface, spans) = worker.surface_column(256, 0);
    assert!(surface.is_none());
    assert!(spans.is_empty());
    let (surface, spans) = worker
        .lod_grid(256, 0, 32, 1, false)
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        surface.is_none() && spans.is_empty(),
        "direct sampling retains End void"
    );
}

#[test]
#[ignore = "daily"]
fn local_carver_cache_is_worker_owned_and_eviction_preserves_terrain() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let generator = OverworldGenerator::new(data.clone(), 12345).unwrap();
    let mut first = generator.worker();
    let mut second = generator.worker();
    let pos = ChunkPos::new(0, 0);
    let origins = |worker: &GeneratorWorker| {
        let mut origins: Vec<_> = worker.state.carver_paths.keys().copied().collect();
        origins.sort_unstable();
        origins
    };
    let before = first.generate_proto(pos).unwrap();
    assert!(!first.state.carver_paths.is_empty());
    assert!(second.state.carver_paths.is_empty());
    second.generate_proto(pos).unwrap();
    assert_eq!(origins(&first), origins(&second));
    let expected = origins(&first);
    first.state.carver_paths.clear();
    // Fill unrelated origins to force eviction on the next local miss.
    for x in 0..WORKER_CARVER_LIMIT as i32 {
        first.state.carver_paths.insert((x, 100_000), None);
    }
    let after = first.generate_proto(pos).unwrap();
    assert_eq!(origins(&first), expected);
    for y in -64..320 {
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(before.block(x, y, z), after.block(x, y, z));
                assert_eq!(before.biome_id_at(x, y, z), after.biome_id_at(x, y, z));
            }
        }
    }
    assert!(
        OverworldGenerator::new(data, -1)
            .unwrap()
            .worker()
            .state
            .carver_paths
            .is_empty()
    );
    assert_eq!(origins(&second), expected);
}

/// A level whose coordinate map moves every column 4096 blocks along X reads the terrain
/// height and biome a level without one has 4096 blocks further on.
#[test]
#[ignore = "daily"]
fn a_coordinate_map_moves_where_terrain_and_biomes_are_read() {
    let data = prepared_data();
    #[derive(Debug)]
    struct Shift;
    impl horizon_core::density::CoordinateMap for Shift {
        fn map(&self, x: i32, z: i32) -> [i32; 2] {
            [x + 4096, z]
        }
    }
    let preset: Value =
        serde_json::from_str(data.world_presets.get("minecraft:normal").unwrap()).unwrap();
    let stem = preset["dimensions"]["minecraft:overworld"].clone();
    let flat = OverworldGenerator::from_stem(data.clone(), 7, &stem, false, None, None, None, None)
        .expect("flat generator");
    let shifted = OverworldGenerator::from_stem(
        data,
        7,
        &stem,
        false,
        None,
        None,
        Some(Arc::new(Shift)),
        None,
    )
    .expect("mapped generator");
    let (mut flat, mut shifted) = (flat.worker(), shifted.worker());
    for x in [0, 37, 200, -515] {
        for z in [-50, 0, 80] {
            let a = flat
                .surface_sample(x + 4096, z)
                .map(|s| (s.height, s.biome));
            let b = shifted.surface_sample(x, z).map(|s| (s.height, s.biome));
            assert_eq!(a, b, "column {x} {z}");
            let quart = [[(x + 4096) >> 2, 16, z >> 2]];
            assert_eq!(
                flat.noise_biomes(&quart),
                shifted.noise_biomes(&[[x >> 2, 16, z >> 2]])
            );
        }
    }
}

/// The prepared worldgen data. Panics naming the missing bundle when this
/// checkout has none: its callers are `#[ignore = "daily"]` tests.
pub(super) fn prepared_data() -> Arc<GeneratorData> {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data")
}

/// A superflat world decorates with what `adjustGenerationSettings` keeps of its biome
/// (26.3 bytecode): the lava lakes of `createLakesList` in the lakes step (0 and 1) when
/// `lakes` is on; the biome's own features with `features` on, but those of the two
/// structure steps (plains' monster rooms are underground structures); nothing of the
/// biome when every layer is air, unless the biome is the_void.
#[test]
#[ignore = "daily"]
fn a_superflat_world_keeps_what_adjust_generation_settings_keeps() {
    let data = prepared_data();
    use super::super::generator_decoration::{Decoration, FlatDecoration};
    let plains = ResolvedBiomeSource::Fixed(super::super::biome_source::FixedBiomeSource {
        biome: "minecraft:plains".into(),
    });
    let kept = |layer: &str, features, lakes, name: &str| {
        let void_gen = layer == "minecraft:air";
        let adjust = FlatDecoration::new(features, lakes, void_gen, false);
        let decoration = Decoration::new_with(&data, &plains, Some(adjust))
            .unwrap()
            .expect("decoration");
        decoration.seed(name).map(|(_, index, step)| (index, step))
    };
    let grass = "minecraft:grass_block";
    // The Overworld preset: lakes and features.
    assert_eq!(
        kept(grass, true, true, "minecraft:lake_lava_underground"),
        Some((0, 1))
    );
    assert_eq!(
        kept(grass, true, true, "minecraft:lake_lava_surface"),
        Some((1, 1))
    );
    assert_eq!(
        kept(grass, true, true, "minecraft:trees_plains").map(|s| s.1),
        Some(9)
    );
    assert_eq!(
        kept(grass, true, true, "minecraft:freeze_top_layer").map(|s| s.1),
        Some(10)
    );
    assert_eq!(kept(grass, true, true, "minecraft:monster_room"), None);
    // Lakes alone: no tree, no flower, no ore.
    assert_eq!(
        kept(grass, false, true, "minecraft:lake_lava_surface"),
        Some((1, 1))
    );
    assert_eq!(kept(grass, false, true, "minecraft:trees_plains"), None);
    assert_eq!(kept(grass, false, true, "minecraft:ore_iron_upper"), None);
    // Features alone: plains' own lakes step stays.
    assert_eq!(
        kept(grass, true, false, "minecraft:lake_lava_surface").map(|s| s.1),
        Some(1)
    );
    assert_eq!(
        kept(grass, true, false, "minecraft:ore_iron_upper").map(|s| s.1),
        Some(6)
    );
    // Neither: the steps run for structures, with no feature in them.
    assert_eq!(
        kept(grass, false, false, "minecraft:lake_lava_surface"),
        None
    );
    // Every layer air (`voidGen`) and a biome other than the_void: no biome features.
    assert_eq!(
        kept("minecraft:air", true, false, "minecraft:trees_plains"),
        None
    );
}

/// A data pack's level stem with a `minecraft:flat` generator opens as `FlatLevelSource`:
/// superflat (so `spawnOriginalMobs` places nothing), over its own dimension type's build
/// range, with no layers (a void) and over a type wholly above the Overworld's noise range.
#[test]
#[ignore = "daily"]
fn a_pack_level_stem_with_a_flat_generator_opens_over_its_dimension_type() {
    let root = test_root();
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let mut ov = WorldgenOverrides::default();
    ov.set(
        overrides::DIMENSION_TYPES,
        "test:deep",
        r#"{"min_y":-128,"height":384,"logical_height":384}"#.to_owned(),
    );
    ov.set(
        overrides::DIMENSION_TYPES,
        "test:high",
        r#"{"min_y":512,"height":256,"logical_height":256}"#.to_owned(),
    );
    let flat = |ty: &str, layers: &str| {
        format!(
            r#"{{"type":"{ty}","generator":{{"type":"minecraft:flat","settings":{{"biome":"plains","layers":[{layers}]}}}}}}"#
        )
    };
    let stone = r#"{"block":"stone","height":1}"#;
    ov.set(
        overrides::DIMENSIONS,
        "test:floor",
        flat("test:deep", stone),
    );
    ov.set(overrides::DIMENSIONS, "test:void", flat("test:deep", ""));
    ov.set(overrides::DIMENSIONS, "test:high", flat("test:high", stone));
    let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
    let open = |dimension| {
        OverworldGenerator::for_world(data.clone(), 0, "minecraft:normal", dimension, false)
    };
    let floor = open("test:floor").expect("a flat level stem opens");
    assert!(floor.is_flat(), "a flat stem's level is superflat");
    assert_eq!(
        floor.pipeline.level(),
        (-128, 384),
        "the stem's own build range"
    );
    assert!(
        open("test:void").is_ok(),
        "a flat stem with no layers opens"
    );
    let high = open("test:high").expect("a flat stem above the noise range opens");
    assert_eq!(high.pipeline.level(), (512, 256));
    assert!(
        !open("minecraft:overworld").unwrap().is_flat(),
        "the noise Overworld is not superflat"
    );
}

/// `FlatLevelGeneratorSettings.CODEC` over a level stem's settings: ids may leave out
/// `minecraft:`, `lakes`/`features` default to false and the biome to Plains; `layers` is
/// required, a layer's height is in `0..=4064` and their sum is at most 4064.
#[test]
fn flat_stem_settings_read_as_the_codec_reads_them() {
    let read =
        |json: &str| OverworldGenerator::flat_settings_of(&serde_json::from_str(json).unwrap());
    let s = read(
        r#"{"layers":[{"block":"bedrock","height":1},{"block":"minecraft:dirt","height":2}],
            "structure_overrides":"villages"}"#,
    )
    .unwrap();
    assert_eq!(
        s.layers,
        [
            ("minecraft:bedrock".into(), 1),
            ("minecraft:dirt".into(), 2)
        ]
    );
    assert_eq!(s.biome, "minecraft:plains");
    assert_eq!(
        s.structure_overrides,
        Some(vec!["minecraft:villages".into()])
    );
    assert!(!s.lakes && !s.features);
    assert_eq!(
        read(r#"{"layers":[],"biome":"the_void"}"#).unwrap().biome,
        "minecraft:the_void"
    );
    for refused in [
        r#"{}"#,
        r#"{"layers":[{"height":1}]}"#,
        r#"{"layers":[{"block":"stone"}]}"#,
        r#"{"layers":[{"block":"stone","height":-1}]}"#,
        r#"{"layers":[{"block":"stone","height":2147483647}]}"#,
        r#"{"layers":[{"block":"stone","height":4000},{"block":"dirt","height":65}]}"#,
    ] {
        assert!(read(refused).is_err(), "{refused}");
    }
    assert!(read(r#"{"layers":[{"block":"stone","height":4064}]}"#).is_ok());
}

/// A superflat Overworld of 331 layers (`bedrock,329*stone,grass_block`, top at Y 267):
/// `FlatLevelSource.getBaseHeight` reads layer indices up to `getMaxY()` (319) only, so a
/// structure's base height is Y 256, inside the stone (26.3 bytecode, #20690).
#[test]
#[ignore = "daily"]
fn a_superflat_base_height_reads_layers_up_to_the_top_y_as_an_index() {
    let root = test_root();
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let settings = FlatSettings {
        layers: vec![
            ("minecraft:bedrock".into(), 1),
            ("minecraft:stone".into(), 329),
            ("minecraft:grass_block".into(), 1),
        ],
        biome: "minecraft:plains".into(),
        structure_overrides: None,
        structure_candidates: None,
        features: false,
        lakes: false,
    };
    let pipeline =
        Arc::new(OverworldGenerator::flat_pipeline(data, 0, &settings, true).expect("flat"));
    let mut worker = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    }
    .worker();
    for kind in [HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg] {
        assert_eq!(pipeline.base_height(&mut worker.state, 3, -7, kind), 256);
    }
    // `getBaseColumn` has no cap: the grass on top is still there.
    let column = pipeline.base_column(&mut worker.state, 3, -7, HeightmapType::WorldSurfaceWg);
    assert_eq!(column.iter().rposition(|&opaque| opaque), Some(330));
}

/// A superflat world's `*_WG` heightmaps stand primed over its layers when
/// the terrain stage ends (`FlatLevelSource.buildTerrain` writes through
/// `ChunkAccess.setBlockState` at `BIOMES`, whose `heightmapsAfter` is the
/// `*_WG` set), unlike a noise world's, which the section-writing fill
/// leaves unprimed for the first decoration read. A decoration-stage write
/// above the layers therefore leaves the `*_WG` maps (but not the final
/// maps) at the layer top.
#[test]
#[ignore = "daily"]
fn a_superflat_worldgen_heightmaps_are_primed_over_the_layers() {
    let root = test_root();
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let settings = FlatSettings {
        layers: vec![
            ("minecraft:bedrock".into(), 1),
            ("minecraft:stone".into(), 3),
            ("minecraft:grass_block".into(), 1),
        ],
        biome: "minecraft:plains".into(),
        structure_overrides: None,
        structure_candidates: None,
        features: false,
        lakes: false,
    };
    let pipeline =
        Arc::new(OverworldGenerator::flat_pipeline(data, 0, &settings, false).expect("flat"));
    let mut worker = OverworldGenerator {
        pipeline,
        noise_clamped: None,
        chunk_shaper: None,
    }
    .worker();
    let mut chunk = worker
        .generate_proto(ChunkPos::new(0, 0))
        .expect("flat proto chunk generates");
    // Bedrock, three stone and the grass top occupy -64..=-60.
    let top = chunk
        .terrain
        .heightmap(HeightmapType::WorldSurfaceWg)
        .expect("superflat terrain primes the worldgen heightmaps")
        .first_available(0, 0)
        .unwrap();
    assert_eq!(top, -59);
    let stone = registry.default_state("minecraft:stone").unwrap();
    chunk.terrain.set_block_worldgen(0, -59, 0, stone).unwrap();
    assert_eq!(
        chunk
            .terrain
            .heightmap(HeightmapType::WorldSurfaceWg)
            .unwrap()
            .first_available(0, 0)
            .unwrap(),
        -59
    );
    assert_eq!(
        chunk
            .terrain
            .heightmap(HeightmapType::WorldSurface)
            .unwrap()
            .first_available(0, 0)
            .unwrap(),
        -58
    );
}

/// A recursive exclusion can visit the same set more than once.
/// Its ordered scan needs the whole table, even for a single start.
#[test]
#[ignore = "daily"]
fn mutually_excluding_rings_keep_all_candidates() {
    let mut data = prepared_data();
    let raw = Arc::get_mut(&mut data)
        .unwrap()
        .structure_resources
        .as_mut()
        .unwrap();
    let set = |distance: i32, other: &str| {
        serde_json::json!({
            "structures": [{"structure": "minecraft:stronghold", "weight": 1}],
            "placement": {
                "type": "minecraft:concentric_rings", "distance": distance,
                "spread": 3, "count": 3, "salt": 0, "preferred_biomes": [],
                "exclusion_zone": {"other_set": other, "chunk_count": 2}
            }
        })
        .to_string()
    };
    raw.sets = BTreeMap::from([
        ("test:inner".into(), set(32, "test:outer")),
        ("test:outer".into(), set(64, "test:inner")),
    ]);
    let generator = OverworldGenerator::new(data, 1234).expect("generator");
    let mut worker = generator.worker();
    // With no preferred biomes the positions stay at the ring centres.
    let first = ChunkPos::new(-99, -131);
    worker.structure_starts(first);
    let inner = worker
        .ring_positions_while("test:inner", &|| false)
        .expect("all candidates available without another search");
    assert_eq!(inner[0], first);
    assert_eq!(inner[1], ChunkPos::new(124, -16));
    assert_eq!(
        worker
            .ring_positions_while("test:outer", &|| false)
            .unwrap()
            .len(),
        3
    );
}

/// Seed 1234's strongholds where vanilla 26.3 puts them
/// (VanillaStructureStartOracle with HORIZON_RINGS). Each search sampled
/// its quarts through fresh resolvers, which broke climate ties their own
/// way: three of the 128 were up to 6 chunks off.
#[test]
#[ignore = "daily"]
fn stronghold_rings_match_vanilla() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    let mut worker = generator.worker();
    // Generating one known stronghold must not force the entire table.
    let first = ChunkPos::new(-100, -125);
    let has_stronghold = |worker: &mut GeneratorWorker| {
        worker
            .structure_starts(first)
            .iter()
            .any(|s| s.name == "minecraft:stronghold")
    };
    assert!(has_stronghold(&mut worker));
    assert!(data.ring_cache.lock().unwrap()[0].1.get().is_none());
    let rings = worker
        .ring_positions("minecraft:strongholds")
        .expect("ring positions");
    assert_eq!(rings.len(), 128);
    for (i, x, z) in [
        (0, -100, -125),
        (1, 131, -12),
        (111, 1190, -560),
        (113, 1305, -112),
    ] {
        assert_eq!(rings[i], ChunkPos::new(x, z), "stronghold {i}");
    }
    worker.forget_structure_starts();
    assert!(has_stronghold(&mut worker));
}

/// An eye of ender and `/locate` find the same stronghold before the rings are known as after,
/// from many places in several worlds, and don't make the whole table for it.
#[test]
#[ignore = "daily"]
fn the_nearest_stronghold_is_the_same_before_the_rings_are_known() {
    const SET: &str = "minecraft:strongholds";
    let names = ["minecraft:stronghold".to_owned()];
    for seed in [1234, 0, -77, 8675309, 4321, i64::MAX] {
        let data = prepared_data();
        let generator = OverworldGenerator::new(data.clone(), seed).expect("generator");
        let mut full = generator.worker();
        let rings = full.ring_positions(SET).expect("ring positions");
        for at in [
            [0, 0],
            [-1500, 900],
            [2600, 2600],
            [9000, -40],
            [-20_000, 11_000],
        ] {
            data.ring_cache.lock().unwrap().clear();
            let generator = OverworldGenerator::new(data.clone(), seed).expect("generator");
            let mut fresh = generator.worker();
            let eye = fresh.nearest_ring_position(SET, at);
            let first = (rings.iter()).min_by_key(|c| {
                super::super::structure::stronghold::ring_distance(**c, at[0], at[1])
            });
            assert_eq!(eye.as_ref(), first, "seed {seed} from {at:?}");
            assert_eq!(full.nearest_ring_position(SET, at), eye);
            let from = [at[0], 64, at[1]];
            let found = fresh.locate(&names, from, 100);
            assert!(found.is_some());
            assert_eq!(
                found,
                full.locate(&names, from, 100),
                "seed {seed} from {at:?}"
            );
            let shared = data.ring_cache.lock().unwrap();
            assert!(
                shared.iter().all(|r| r.1.get().is_none()),
                "the whole table was made"
            );
        }
    }
}

/// Seed 8675309's giant ruined portal starts in chunk (-26, 23) and lies
/// wholly in (-26, 24): its own chunk still holds the start, as vanilla's
/// getAllStarts does, though no piece reaches it.
#[test]
#[ignore = "daily"]
fn a_chunk_holds_its_starts_whose_pieces_lie_elsewhere() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data, 8675309).expect("generator");
    let mut worker = generator.worker();
    let proto = worker
        .generate_proto(ChunkPos::new(-26, 23))
        .expect("proto");
    let own: Vec<_> = proto.own_starts().iter().map(|s| s.name.clone()).collect();
    assert!(
        own.iter().any(|n| n == "minecraft:ruined_portal_mountain"),
        "{own:?}"
    );
}

/// Chunks no ring search can end near are decided without the rings,
/// which stay unsearched, and get the starts they get with them.
#[test]
#[ignore = "daily"]
fn chunks_far_from_the_rings_do_not_search_them() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data.clone(), 4321).expect("generator");
    let mut worker = generator.worker();
    let summary = |worker: &mut GeneratorWorker, c: ChunkPos| -> Vec<(String, i32, i32)> {
        worker
            .structure_starts(c)
            .iter()
            .map(|s| (s.name.clone(), s.chunk.x, s.chunk.z))
            .collect()
    };
    let chunks: Vec<ChunkPos> = (-24..=24)
        .step_by(3)
        .flat_map(|x| (-24..=24).step_by(3).map(move |z| ChunkPos::new(x, z)))
        .collect();
    let before: Vec<_> = chunks.iter().map(|&c| summary(&mut worker, c)).collect();
    assert!(before.iter().any(|s| !s.is_empty()), "no starts to compare");
    let searched = || data.ring_cache.lock().unwrap()[0].1.get().is_some();
    assert!(!searched());
    let rings = worker
        .ring_positions("minecraft:strongholds")
        .expect("ring positions");
    assert_eq!(rings.len(), 128);
    assert!(searched());
    worker.forget_structure_starts();
    let after: Vec<_> = chunks.iter().map(|&c| summary(&mut worker, c)).collect();
    assert_eq!(before, after);
}

/// A map's structure search skips a chunk's starts when no wanted structure's start
/// piece and biome fit there (#8669). Over the candidate chunks of every random-spread
/// set around the camp TiesB2007's map went looking from, a skipped structure is never
/// one the chunk's full starts hold, and some are skipped.
#[test]
#[ignore = "daily"]
fn may_start_never_skips_a_start_the_chunk_holds() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data, -3292718948513116954).expect("generator");
    let mut worker = generator.worker();
    let (mut held, mut skipped) = (0, 0);
    for x in 212..332 {
        for z in -481..-361 {
            let chunk = ChunkPos::new(x, z);
            let checks = worker.may_start_answers(chunk);
            if checks.is_empty() {
                continue;
            }
            let starts: Vec<String> = (worker.structure_starts(chunk).iter())
                .map(|s| s.name.clone())
                .collect();
            for (name, may_start) in checks {
                if starts.contains(&name) {
                    assert!(
                        may_start,
                        "{name} starts in {chunk:?}, but its check skips it"
                    );
                    held += 1;
                } else if !may_start {
                    skipped += 1;
                }
            }
        }
    }
    assert!(held > 0 && skipped > 0, "held {held}, skipped {skipped}");
}

/// Generators of one seed and dimension share their ring positions;
/// another seed or generator gets its own, and old entries go.
#[test]
#[ignore = "daily"]
fn ring_positions_are_shared_by_seed_and_dimension() {
    let data = prepared_data();
    let first = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    let again = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    {
        let cache = data.ring_cache.lock().unwrap();
        assert_eq!(cache.len(), 1);
        // The cache's handle and the two generators'.
        assert_eq!(Arc::strong_count(&cache[0].1), 3);
    }
    drop((first, again));
    let a = data.rings_for(1, &serde_json::json!({ "settings": "a" }));
    assert!(Arc::ptr_eq(
        &a,
        &data.rings_for(1, &serde_json::json!({ "settings": "a" }))
    ));
    assert!(!Arc::ptr_eq(
        &a,
        &data.rings_for(2, &serde_json::json!({ "settings": "a" }))
    ));
    assert!(!Arc::ptr_eq(
        &a,
        &data.rings_for(1, &serde_json::json!({ "settings": "b" }))
    ));
    for seed in 10..10 + RING_CACHE_LIMIT as i64 {
        data.rings_for(seed, &serde_json::json!({ "settings": "a" }));
    }
    assert_eq!(data.ring_cache.lock().unwrap().len(), RING_CACHE_LIMIT);
    assert!(!Arc::ptr_eq(
        &a,
        &data.rings_for(1, &serde_json::json!({ "settings": "a" }))
    ));
}

/// Generators of every seed share their biome source's decoration, the
/// one the world screens' preload built; another dimension gets its own.
#[test]
#[ignore = "daily"]
fn decoration_is_shared_by_biome_source() {
    let data = prepared_data();
    data.prepare_decoration("minecraft:normal", "minecraft:overworld")
        .expect("decoration");
    let built = |i: usize| {
        let cache = data.decorations.lock().unwrap();
        let slot = cache[i].1.get().expect("built").clone();
        slot.expect("decoration").expect("feature resources")
    };
    let prepared = built(0);
    // The cache's handle and ours.
    assert_eq!(Arc::strong_count(&prepared), 2);
    let first = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    let other = OverworldGenerator::new(data.clone(), -7).expect("generator");
    assert_eq!(Arc::strong_count(&prepared), 4);
    assert_eq!(data.decorations.lock().unwrap().len(), 1);
    let nether = OverworldGenerator::for_dimension(
        data.clone(),
        1234,
        "minecraft:normal",
        "minecraft:the_nether",
    )
    .expect("generator");
    assert_eq!(data.decorations.lock().unwrap().len(), 2);
    assert!(!Arc::ptr_eq(&prepared, &built(1)));
    drop((first, other, nether));
    assert_eq!(Arc::strong_count(&prepared), 2);
}

#[test]
fn parameter_reports_quantize_like_vanilla() {
    let report = r#"{"biomes":[{"biome":"minecraft:plains","parameters":{
        "temperature":[-0.45,-0.15],"humidity":[-1.0,-0.35],"continentalness":[-0.11,0.03],
        "erosion":[0.45,0.55],"depth":0.0,"weirdness":[-0.2633,-0.05],"offset":0.0}}]}"#;
    let table: Value = serde_json::from_str(&quantize_parameter_report(report).unwrap()).unwrap();
    assert_eq!(
        table,
        serde_json::json!([{"coordinates":[[-4500,-1500],[-10000,-3500],[-1100,300],
            [4500,5500],[0,0],[-2633,-500]],"offset":0,"biome":"minecraft:plains"}])
    );
    assert!(
        quantize_parameter_report(r#"{"biomes":[{"parameters":{"temperature":"x"}}]}"#).is_err()
    );
}
#[test]
fn neighbour_work_cleanup_keeps_active_keys_and_releases_idle_keys() {
    let work = ChunkWork::new();
    let first = work.at((0, 0));
    let held = first.lock().unwrap();
    let same = work.at((0, 0));
    assert!(Arc::ptr_eq(&first, &same));
    assert!(!Arc::ptr_eq(&first, &work.at((1, 0))));
    // Sweep many expired weak entries while a builder and a prospective
    // waiter retain their key. Cleanup must not split their coordination.
    for x in 1..8192 {
        drop(work.at((x, 1)));
    }
    assert!(
        work.0
            .iter()
            .map(|s| s.lock().unwrap().len())
            .sum::<usize>()
            <= 4096
    );
    assert!(Arc::ptr_eq(&same, &work.at((0, 0))));
    let weak = Arc::downgrade(&first);
    drop(held);
    drop((first, same));
    assert!(weak.upgrade().is_none());
    let next = work.at((0, 0));
    assert_eq!(Arc::strong_count(&next), 1);
}

/// Emptying the shared caches (every worker idle) changes no chunk: the
/// chunks generated after it have the same blocks and biomes.
#[test]
#[ignore = "daily"]
fn released_caches_generate_the_same_chunks() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
    let settings: Value =
        serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()]).unwrap();
    let generator = OverworldGenerator {
        pipeline: Arc::new(
            Pipeline::new(
                data,
                12345,
                XoroshiroRandom::new(12345),
                generator_json,
                &settings,
                true,
                Some((-64, 384)),
                None,
            )
            .expect("pipeline"),
        ),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let contents = |chunk: &ProtoChunk| {
        let (x0, z0) = (chunk.position().x * 16, chunk.position().z * 16);
        let mut out = Vec::new();
        for y in (-64..320).step_by(3) {
            for z in 0..16 {
                for x in 0..16 {
                    out.push(chunk.block(x0 + x, y, z0 + z).0);
                    out.push(chunk.biome_id_at(x0 + x, y, z0 + z).0);
                }
            }
        }
        out
    };
    let mut worker = generator.worker();
    let chunks = [
        ChunkPos::new(11, -11),
        ChunkPos::new(12, -11),
        ChunkPos::new(-3, 7),
    ];
    let before: Vec<_> = chunks
        .iter()
        .map(|&p| contents(&worker.generate_proto(p).unwrap()))
        .collect();
    assert!(generator.cache_census().biome_chunks > 0);
    generator.release_caches();
    worker.release();
    let census = generator.cache_census();
    assert_eq!((census.biome_chunks, census.carver_entries), (0, 0));
    // The other way round, so a neighbour's biomes come from the cache
    // where they were made before, and the reverse.
    for (&p, before) in chunks.iter().zip(&before).rev() {
        assert_eq!(
            &contents(&worker.generate_proto(p).unwrap()),
            before,
            "chunk {p:?}"
        );
    }
}

/// A chunk shaper's `keeps_piece` trims the structure starts: refused pieces are left out,
/// and a start whose first piece is refused goes.
#[test]
#[ignore = "daily"]
fn a_chunk_shaper_keeps_structures_out_of_its_shape() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let pipeline = || {
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
        let generator_json = preset["dimensions"]["minecraft:overworld"]["generator"].clone();
        let settings: Value =
            serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()])
                .unwrap();
        Arc::new(
            Pipeline::new(
                data,
                12345,
                XoroshiroRandom::new(12345),
                &generator_json,
                &settings,
                true,
                Some((-64, 384)),
                None,
            )
            .expect("pipeline"),
        )
    };
    #[derive(Debug)]
    struct Below(i32);
    impl horizon_core::chunk_shape::ChunkShaper for Below {
        fn shape(
            &self,
            _: i32,
            _: i32,
            _: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
        ) {
        }
        fn keeps_piece(&self, _: [i32; 3], max: [i32; 3]) -> bool {
            max[2] <= self.0
        }
    }
    let starts = |filter: Option<i32>| {
        let pipeline = pipeline();
        if let Some(z) = filter {
            pipeline.set_piece_filter(Arc::new(Below(z)));
        }
        let generator = OverworldGenerator {
            pipeline: pipeline.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        };
        let mut worker = generator.worker();
        pipeline.structure_starts(&mut worker.state, ChunkPos::new(11, -11)) // ancient city
    };
    let all = starts(None);
    let city = all.first().expect("fixture must have a start");
    let first = city.pieces[0].bounding_box();
    let reach = city
        .pieces
        .iter()
        .map(|p| p.bounding_box().max[2])
        .max()
        .unwrap();
    assert!(
        reach > first.max[2],
        "fixture must reach past its first piece"
    );
    // Cut just past the first piece: it stays, the pieces beyond go.
    let cut = starts(Some(first.max[2]));
    let trimmed = cut
        .iter()
        .find(|s| s.name == city.name)
        .expect("start kept");
    assert!(trimmed.pieces.len() < city.pieces.len());
    assert!(
        trimmed
            .pieces
            .iter()
            .all(|p| p.bounding_box().max[2] <= first.max[2])
    );
    // Cut before the first piece: the start goes.
    let gone = starts(Some(first.max[2] - 1 - (first.max[2] - first.min[2])));
    assert!(gone.iter().all(|s| s.name != city.name));

    // A saved start stays whole wherever it falls among the chunk's starts: here the
    // ancient city, whose set comes first, is saved in a chunk that generates a start of a
    // later set, and a shaper that refuses every piece leaves the saved start alone and
    // drops the new one.
    let search = pipeline();
    let mut searcher = OverworldGenerator {
        pipeline: search.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    }
    .worker();
    let (chunk, new) = (0..64)
        .flat_map(|i| (0..64).map(move |j| ChunkPos::new(i - 32, j - 32)))
        .find_map(|chunk| {
            let found = search.structure_starts(&mut searcher.state, chunk);
            let new = found.first()?.clone();
            (found.len() == 1 && new.name != city.name).then_some((chunk, new))
        })
        .expect("a chunk with a start");
    // The city's saved tag, as if this chunk owned it (its pieces stay where they are).
    let saved = {
        let mut tag = city.save().unwrap();
        if let horizon_core::nbt::Tag::Compound(map) = &mut tag {
            map.insert("ChunkX".into(), horizon_core::nbt::Tag::Int(chunk.x));
            map.insert("ChunkZ".into(), horizon_core::nbt::Tag::Int(chunk.z));
        }
        let mut tags = horizon_core::nbt::Compound::new();
        tags.insert(city.name.as_str().into(), tag);
        tags
    };
    let tags = saved.clone();
    let filtered = pipeline();
    filtered.set_saved_starts(Arc::new(move |pos| (pos == chunk).then(|| tags.clone())));
    let generator = OverworldGenerator {
        pipeline: filtered.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    // Without a shaper both are there, the saved one first.
    let got = filtered.structure_starts(&mut generator.worker().state, chunk);
    let names: Vec<_> = got.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, [city.name.as_str(), new.name.as_str()]);
    let filtered = pipeline();
    let tags = saved;
    filtered.set_saved_starts(Arc::new(move |pos| (pos == chunk).then(|| tags.clone())));
    filtered.set_piece_filter(Arc::new(Below(i32::MIN)));
    let generator = OverworldGenerator {
        pipeline: filtered.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let got = filtered.structure_starts(&mut generator.worker().state, chunk);
    let names: Vec<_> = got.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, [city.name.as_str()], "new {} trimmed", new.name);
    assert_eq!(
        got[0].pieces.len(),
        city.pieces.len(),
        "the saved start keeps every piece"
    );

    // A column's sampled surface carries the shaper's runs, as the finished chunk does.
    #[derive(Debug)]
    struct Columns;
    impl horizon_core::chunk_shape::ChunkShaper for Columns {
        fn shape(
            &self,
            cx: i32,
            cz: i32,
            fill: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
        ) {
            use horizon_core::chunk_shape::ShapedRun;
            if (cx, cz) != (0, 0) {
                return;
            }
            let run = |x, y, height, block| ShapedRun {
                x,
                z: 0,
                y,
                height,
                block,
            };
            // x 0: cleared, then a stone block from 10 to 20.
            fill(run(0, -64, 448, "minecraft:air"));
            fill(run(0, 10, 10, "minecraft:stone"));
            // x 1: cleared, then water from 30 to 40 over a stone floor at 29.
            fill(run(1, -64, 448, "minecraft:air"));
            fill(run(1, 29, 1, "minecraft:stone"));
            fill(run(1, 30, 10, "minecraft:water"));
            // x 3: nothing left.
            fill(run(3, -64, 448, "minecraft:air"));
            // x 4: stone above the build height (-64..320), which lays no block.
            fill(run(4, 400, 1, "minecraft:stone"));
        }
        fn keeps_piece(&self, _: [i32; 3], _: [i32; 3]) -> bool {
            true
        }
    }
    let pipeline = pipeline();
    let generator = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: Some(Arc::new(Columns)),
    };
    let mut worker = generator.worker();
    let registry = generator.data().registry();
    let state = |name| registry.default_state(name).unwrap();
    let shaped = |worker: &mut GeneratorWorker, x| {
        let sample = worker.surface_sample(x, 0).expect("generated surface");
        generator.shaped_surface(x, 0, sample)
    };
    let stone = shaped(&mut worker, 0).expect("a stone surface");
    assert_eq!(
        (stone.height, stone.state, stone.water),
        (20, state("minecraft:stone"), None)
    );
    let sea = shaped(&mut worker, 1).expect("a floor under water");
    assert_eq!((sea.height, sea.state), (30, state("minecraft:stone")));
    assert_eq!(sea.water, Some((40, state("minecraft:water"))));
    let plain = worker.surface_sample(2, 0).unwrap();
    let kept = shaped(&mut worker, 2).unwrap();
    assert_eq!(
        (kept.height, kept.state, kept.water),
        (plain.height, plain.state, plain.water)
    );
    assert!(
        shaped(&mut worker, 3).is_none(),
        "an emptied column has no surface"
    );
    let plain = worker.surface_sample(4, 0).unwrap();
    let above = shaped(&mut worker, 4).unwrap();
    assert_eq!(
        (above.height, above.state, above.water),
        (plain.height, plain.state, plain.water),
        "a run above the build height changes nothing"
    );
}

/// Equal concurrent misses share one biome volume and the same mutable
/// structure pieces. Exercise cold ring startup before work coordination,
/// then cache eviction and explicit start invalidation with old Arcs alive.
#[test]
#[ignore = "daily"]
fn concurrent_neighbours_share_results_and_survive_invalidation() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
    let settings: Value =
        serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()]).unwrap();
    let pipeline = Arc::new(
        Pipeline::new(
            data,
            12345,
            XoroshiroRandom::new(12345),
            generator_json,
            &settings,
            true,
            Some((-64, 384)),
            None,
        )
        .expect("pipeline"),
    );
    let generator = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let barrier = std::sync::Barrier::new(6);
    let pos = ChunkPos::new(11, -11); // ancient city for this seed
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..6)
            .map(|_| {
                scope.spawn(|| {
                    let mut worker = generator.worker();
                    barrier.wait();
                    let biomes = pipeline.biome_chunk(&mut worker.state, pos).unwrap();
                    let starts = pipeline.structure_starts(&mut worker.state, pos);
                    (biomes, starts)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let (biomes, starts) = &results[0];
    assert!(!starts.is_empty(), "fixture must exercise shared pieces");
    for (b, s) in &results[1..] {
        assert!(Arc::ptr_eq(biomes, b));
        assert_eq!(starts.len(), s.len());
        for (first, other) in starts.iter().zip(s) {
            assert!(Arc::ptr_eq(first, other));
        }
    }
    // Two generations of other chunks push this one out of its cache shard.
    {
        let target_shard = shard_of((pos.x, pos.z), CACHE_SHARDS);
        let per_shard = (CACHE_LIMIT / CACHE_SHARDS).max(2);
        let mut inserted = 0usize;
        for x in 0.. {
            if shard_of((x, 10000), CACHE_SHARDS) == target_shard {
                pipeline.biome_cache.insert((x, 10000), biomes.clone());
                inserted += 1;
                if inserted >= per_shard {
                    break;
                }
            }
        }
        assert!(pipeline.biome_cache.len() <= CACHE_LIMIT);
    }
    let mut worker = generator.worker();
    let rebuilt = pipeline.biome_chunk(&mut worker.state, pos).unwrap();
    assert!(!Arc::ptr_eq(biomes, &rebuilt));
    assert!(pipeline.biome_cache.len() <= CACHE_LIMIT);
    for section in 0..24 {
        assert_eq!(biomes.section(section), rebuilt.section(section));
    }
    worker.forget_structure_starts();
    let fresh = worker.structure_starts(pos);
    assert_eq!(starts.len(), fresh.len());
    for (old, new) in starts.iter().zip(&fresh) {
        assert!(!Arc::ptr_eq(old, new));
        assert_eq!(old.name, new.name);
        assert_eq!(old.bounding_box, new.bounding_box);
    }
    let again = worker.structure_starts(pos);
    for (first, hit) in fresh.iter().zip(&again) {
        assert!(Arc::ptr_eq(first, hit));
    }
}

/// The resources the worldgen tests read.
pub(super) fn test_root() -> std::path::PathBuf {
    std::env::var_os("HORIZON_TEST_RESOURCES")
        .or_else(|| std::env::var_os("HORIZON_RESOURCES"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
        })
}
#[test]
#[ignore = "daily"]
fn saved_starts_match_generated_layouts() {
    use super::super::structure::start::Piece;
    use horizon_core::nbt::Compound;
    let root =
        std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    for seed in [12345, 1234] {
        for (dimension, names) in [
            (
                "minecraft:overworld",
                &[
                    "village_plains",
                    "village_desert",
                    "village_savanna",
                    "village_snowy",
                    "village_taiga",
                    "pillager_outpost",
                    "ancient_city",
                    "trail_ruins",
                    "trial_chambers",
                    "shipwreck",
                    "shipwreck_beached",
                    "ocean_ruin_warm",
                    "ocean_ruin_cold",
                    "igloo",
                    "ruined_portal",
                    "mansion",
                    "monument",
                    "mineshaft",
                    "stronghold",
                ][..],
            ),
            (
                "minecraft:the_nether",
                &["bastion_remnant", "nether_fossil", "fortress"][..],
            ),
            ("minecraft:the_end", &["end_city"][..]),
        ] {
            let generator = OverworldGenerator::for_dimension(
                data.clone(),
                seed,
                "minecraft:normal",
                dimension,
            )
            .unwrap();
            let mut worker = generator.worker();
            let mut originals = Vec::new();
            // A naturally generated area, including unsupported starts sharing its chunks.
            if seed == 12345 && dimension == "minecraft:overworld" {
                let starts = worker.structure_starts(ChunkPos::new(11, -11));
                assert!(starts.iter().any(|s| s.name == "minecraft:ancient_city"));
                originals.extend(starts);
            }
            for (i, name) in names.iter().enumerate() {
                let name = format!("minecraft:{name}");
                let pos = if dimension == "minecraft:the_end" {
                    ChunkPos::new(-15, -76)
                } else {
                    ChunkPos::new(i as i32 * 3, 0)
                };
                // A monument needs open ocean around it, which this small area may not
                // have: search a cell per spacing step. `structure_start` generates the
                // structure wherever its own checks pass, not only in the set's chunk.
                let search: Vec<ChunkPos> = if name == "minecraft:monument" {
                    (0..1024)
                        .map(|i| {
                            ChunkPos::new(pos.x + (i % 32 - 16) * 32, pos.z + (i / 32 - 16) * 32)
                        })
                        .collect()
                } else {
                    std::iter::once(pos)
                        .chain((1..64).map(|i| ChunkPos::new(pos.x + i % 8, pos.z + i / 8)))
                        .collect()
                };
                originals.push(
                    search
                        .into_iter()
                        .find_map(|pos| worker.structure_start(&name, pos))
                        .unwrap_or_else(|| panic!("{seed} {name}")),
                );
            }
            let mut saved = HashMap::<(i32, i32), Compound>::new();
            worker.forget_structure_starts();
            // A fortress start's first piece is built through the `BridgeCrossing`
            // constructor, so vanilla saves it as `nebcr`, which the registry reads
            // back as a plain bridge crossing: only the kind's name differs.
            let kinds = |s: String| s.replace("kind: Start,", "kind: BridgeCrossing,");
            for original in &mut originals {
                // Locating a generated start can increment its count. A nonzero value also
                // proves that loading did not silently fall back to seed-identical generation.
                if original.pieces.iter().all(|p| {
                    matches!(p, Piece::Pool(_))
                        || matches!(
                            p.type_name(),
                            "minecraft:shipwreck"
                                | "minecraft:orp"
                                | "minecraft:iglu"
                                | "minecraft:rupo"
                                | "minecraft:wmp"
                                | "minecraft:nefos"
                                | "minecraft:ecp"
                                | "minecraft:omb"
                        )
                        // The mineshaft, fortress and stronghold pieces read their own tags.
                        || ["minecraft:ms", "minecraft:ne", "minecraft:sh"]
                            .iter()
                            .any(|prefix| p.type_name().starts_with(prefix))
                }) {
                    Arc::get_mut(original)
                        .expect("uncached placement start")
                        .references = 3;
                }
                saved
                    .entry((original.chunk.x, original.chunk.z))
                    .or_default()
                    .insert(original.name.as_str().into(), original.save().unwrap());
            }
            generator.set_saved_starts(Arc::new(move |pos| saved.get(&(pos.x, pos.z)).cloned()));
            for original in &originals {
                let starts = worker.structure_starts(original.chunk);
                let loaded = starts
                    .iter()
                    .find(|s| s.name == original.name)
                    .expect("saved or fallback start");
                assert_eq!(
                    loaded.save(),
                    original.save(),
                    "{seed} {}: every saved field",
                    original.name
                );
                assert_eq!(
                    kinds(format!("{loaded:?}")),
                    kinds(format!("{original:?}")),
                    "{seed} {}: every runtime field",
                    original.name
                );
                let again = generator.worker().structure_starts(original.chunk);
                assert!(
                    again.iter().any(|s| Arc::ptr_eq(s, loaded)),
                    "workers share admitted starts"
                );
            }
        }
    }
}
/// The block registry the worldgen bundle needs. `GeneratorData` keeps it
/// for as long as the generator lives, so it is shared, not freed.
static TEST_REGISTRY: std::sync::LazyLock<BlockRegistry> =
    std::sync::LazyLock::new(|| crate::level::data::load_registry(&test_root()).expect("registry"));

/// The world presets with their own noise settings generate the terrain
/// those settings describe: the amplified and large-biome presets are not
/// the overworld's terrain under another name.
#[test]
#[ignore = "daily"]
fn world_presets_use_their_own_noise_settings() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let data = GeneratorData::load(&root.join("worldgen"), &TEST_REGISTRY).expect("worldgen data");
    let surface = |preset: &str| {
        let generator =
            OverworldGenerator::for_world(data.clone(), 1234, preset, "minecraft:overworld", false)
                .expect("generator");
        let mut worker = generator.worker();
        (0..32)
            .map(|i| {
                worker
                    .surface_sample(i * 137, i * 91)
                    .expect("surface")
                    .height
            })
            .collect::<Vec<_>>()
    };
    let normal = surface("minecraft:normal");
    assert!(normal.iter().all(|height| (0..384).contains(height)));
    assert_ne!(normal, surface("minecraft:amplified"));
    assert_ne!(normal, surface("minecraft:large_biomes"));
}

pub(super) struct ProtoSnapshot {
    position: ChunkPos,
    stage: PreLightChunkStage,
    decorated: bool,
    min_y: i32,
    height: i32,
    sections: Vec<horizon_core::nbt::Tag>,
    biomes: Vec<[BiomeId; 64]>,
    heightmaps: Vec<Option<Vec<u64>>>,
    postprocessing: Vec<Vec<u16>>,
    block_ticks: Vec<horizon_core::ticks::SavedTick>,
    fluid_ticks: Vec<horizon_core::ticks::SavedTick>,
    block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
    entities: Vec<horizon_core::nbt::Compound>,
    structure_starts_len: usize,
}

impl ProtoSnapshot {
    pub(super) fn of(chunk: &ProtoChunk) -> Self {
        let section_count = (chunk.terrain.height() / 16) as usize;
        assert!(
            chunk.terrain.section(section_count).is_none(),
            "unexpected extra terrain section"
        );
        let mut sections = Vec::with_capacity(section_count);
        let mut biomes = Vec::with_capacity(section_count);
        for idx in 0..section_count {
            sections.push(chunk.terrain.section(idx).unwrap().to_nbt().unwrap());
            biomes.push(*chunk.biomes.section(idx).unwrap());
        }
        let heightmaps = HeightmapType::ALL
            .into_iter()
            .map(|kind| chunk.terrain.heightmap(kind).map(|m| m.raw_data().to_vec()))
            .collect();
        Self {
            position: chunk.position(),
            stage: chunk.terrain.generation_stage(),
            decorated: chunk.decorated,
            min_y: chunk.terrain.min_y(),
            height: chunk.terrain.height(),
            sections,
            biomes,
            heightmaps,
            postprocessing: chunk.terrain.postprocessing().to_vec(),
            block_ticks: chunk.terrain.block_ticks().pack(0).to_vec(),
            fluid_ticks: chunk.terrain.fluid_ticks().pack(0).to_vec(),
            block_entities: chunk.block_entities.clone(),
            entities: chunk.entities.clone(),
            structure_starts_len: chunk.structure_starts.len(),
        }
    }
}

pub(super) fn assert_proto_snapshot_equal(a: &ProtoSnapshot, b: &ProtoSnapshot, label: &str) {
    assert_eq!(a.position, b.position, "{label}: chunk position");
    assert_eq!(a.stage, b.stage, "{label}: generation stage");
    assert_eq!(a.decorated, b.decorated, "{label}: decorated flag");
    assert_eq!(a.min_y, b.min_y, "{label}: min_y");
    assert_eq!(a.height, b.height, "{label}: height");
    assert_eq!(a.sections.len(), b.sections.len(), "{label}: section count");
    for (idx, ((sa, sb), (ba, bb))) in a
        .sections
        .iter()
        .zip(&b.sections)
        .zip(a.biomes.iter().zip(&b.biomes))
        .enumerate()
    {
        assert_eq!(sa, sb, "{label}: section {idx} NBT");
        assert_eq!(ba, bb, "{label}: biome section {idx}");
    }
    for ((ha, hb), kind) in a
        .heightmaps
        .iter()
        .zip(&b.heightmaps)
        .zip(HeightmapType::ALL)
    {
        assert_eq!(ha, hb, "{label}: heightmap {kind:?}");
    }
    assert_eq!(
        a.postprocessing, b.postprocessing,
        "{label}: postprocessing"
    );
    assert_eq!(a.block_ticks, b.block_ticks, "{label}: block ticks");
    assert_eq!(a.fluid_ticks, b.fluid_ticks, "{label}: fluid ticks");
    assert_eq!(
        a.block_entities, b.block_entities,
        "{label}: block entities"
    );
    assert_eq!(a.entities, b.entities, "{label}: entities");
    assert_eq!(
        a.structure_starts_len, b.structure_starts_len,
        "{label}: structure starts count"
    );
}

pub(super) fn assert_proto_chunk_byte_equal(a: &ProtoChunk, b: &ProtoChunk, label: &str) {
    assert_proto_snapshot_equal(&ProtoSnapshot::of(a), &ProtoSnapshot::of(b), label);
}

/// Private temporary directory created atomically with a non-recursive
/// `DirBuilder` (`0o700` on Unix) so a test fixture never reuses or deletes
/// a directory it did not create.
pub(super) struct TempDirGuard(pub(super) std::path::PathBuf);

impl TempDirGuard {
    pub(super) fn create(prefix: &str) -> Self {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static SEQ: AtomicU64 = AtomicU64::new(0);

        let base = std::env::temp_dir();
        let pid = std::process::id();
        Self::create_with(&base, |attempt| {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let nonce = RandomState::new().hash_one((pid, seq, attempt, nanos));
            format!("{prefix}-{pid}-{seq}-{nanos:x}-{nonce:016x}")
        })
    }

    pub(super) fn create_with(base: &Path, mut next_name: impl FnMut(u64) -> String) -> Self {
        let builder = Self::private_dir_builder();
        for attempt in 0..1024u64 {
            let path = base.join(next_name(attempt));
            match builder.create(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!(
                    "failed to create temporary directory {}: {err}",
                    path.display()
                ),
            }
        }
        panic!(
            "failed to create a unique temporary directory under {} after 1024 attempts",
            base.display()
        );
    }

    fn private_dir_builder() -> fs::DirBuilder {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            builder
        }
        #[cfg(not(unix))]
        {
            fs::DirBuilder::new()
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    pub(super) fn create_subdir(&self, name: &str) -> std::path::PathBuf {
        let path = self.0.join(name);
        Self::private_dir_builder()
            .create(&path)
            .unwrap_or_else(|err| {
                panic!(
                    "failed to create temporary subdirectory {}: {err}",
                    path.display()
                )
            });
        path
    }

    pub(super) fn write_json(&self, rel: &str, value: &Value) {
        fs::write(
            self.path().join(rel),
            serde_json::to_vec(value).expect("serialize bundle file"),
        )
        .expect("write bundle file");
    }

    pub(super) fn write_bundle(&self, rel: &str, entries: &[(&str, Value)]) {
        let map: serde_json::Map<String, Value> = entries
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_owned(),
                    Value::String(serde_json::to_string(v).expect("serialize bundle entry")),
                )
            })
            .collect();
        self.write_json(rel, &Value::Object(map));
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "daily"]
fn worker_reuse_matches_fresh_workers_on_overworld_bundle() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let generator = OverworldGenerator::new(data, 12345).unwrap();
    let centers = [ChunkPos::new(0, 0), ChunkPos::new(3, 0)];
    let order_a = [1, 0];
    let order_b = [0, 1];
    let _ = super::synthetic_tests::verify_worker_reuse_on_centers(
        &generator,
        &centers,
        &[&order_a, &order_b],
    );
}
