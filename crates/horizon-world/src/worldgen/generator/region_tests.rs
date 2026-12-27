use super::super::{
    biome_source::regions::{LayoutRegion, RegionLayout, RegionPoint, SelectorParams},
    structure::{jigsaw::JigsawContext, start::StartContext},
};
use super::*;

/// An Overworld of two one-biome regions. None without a worldgen bundle.
fn two_region_pipeline() -> Option<Arc<Pipeline<XoroshiroRandom>>> {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
        });
    if !root.join("worldgen/world_presets.json").exists() {
        eprintln!("skipping: no worldgen bundle at {}", root.display());
        return None;
    }
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    // One point over every climate: a region's quarts are all its one biome.
    let region = |id: &str, biome: &str| LayoutRegion {
        owner: "test".to_owned(),
        id: id.to_owned(),
        weight: 1,
        points: vec![RegionPoint {
            biome: biome.to_owned(),
            intervals: [(-2., 2.); 6],
            offset: 0.,
        }],
        substituted: false,
    };
    let biomes = ["minecraft:mushroom_fields", "minecraft:ice_spikes"];
    let layout = RegionLayout {
        selector: SelectorParams {
            cell: 4,
            vanilla_weight: 0,
            ..SelectorParams::current()
        },
        regions: vec![region("test:a", biomes[0]), region("test:b", biomes[1])],
    };
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
    let settings: Value =
        serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()]).unwrap();
    Some(Arc::new(
        Pipeline::new(
            data,
            12345,
            XoroshiroRandom::new(12345),
            generator_json,
            &settings,
            true,
            Some((-64, 384)),
            Some(&layout),
        )
        .expect("pipeline"),
    ))
}
fn generator(pipeline: Arc<Pipeline<XoroshiroRandom>>) -> OverworldGenerator {
    OverworldGenerator {
        pipeline,
        noise_clamped: None,
        chunk_shaper: None,
    }
}

/// A chunk that stands in for an alias of itself reads its biomes through the zoom at the
/// alias, not the ones baked where it was generated. Moved back, it has the baked ones again.
#[test]
fn a_shifted_chunk_does_not_answer_with_the_biomes_baked_at_its_own_place() {
    let Some(pipeline) = two_region_pipeline() else {
        return;
    };
    let mut chunk = (generator(pipeline)
        .worker()
        .generate_proto(ChunkPos::new(1, 0)))
    .expect("chunk");
    assert!(chunk.current_block_biomes().is_some());
    chunk.shift_chunks([64, 0]);
    assert!(chunk.current_block_biomes().is_none());
    chunk.shift_chunks([-64, 0]);
    assert!(chunk.current_block_biomes().is_some());
}

/// Structure placement's biome checks (`couldStructureExistInColumn` and the start's
/// noise biome) read the region that owns their own column, on both sides of a border.
#[test]
fn structure_biome_checks_read_the_region_at_their_own_quart() {
    let Some(pipeline) = two_region_pipeline() else {
        return;
    };
    let mut worker = generator(pipeline.clone()).worker();
    assert!(matches!(pipeline.source, ResolvedBiomeSource::Regions(_)));
    let id = |biome| pipeline.data.biome_id(biome).expect("vanilla biome");
    // Seed 12345, cell 4, weights [0, 1, 1]: independently calculated border quarts.
    for (x, expected, other) in [
        (7, "minecraft:ice_spikes", "minecraft:mushroom_fields"),
        (8, "minecraft:mushroom_fields", "minecraft:ice_spikes"),
    ] {
        let mut queries = StructureQueries {
            pipeline: &*pipeline,
            worker: &mut worker.state,
            valid: BTreeSet::from([id(expected)]),
        };
        assert_eq!(queries.noise_biome([x, 16, 0]), id(expected), "quart {x}");
        assert!(queries.column_has_valid_biome(x * 4, 0, 0, 64), "quart {x}");
        queries.valid = BTreeSet::from([id(other)]);
        assert!(
            !queries.column_has_valid_biome(x * 4, 0, 0, 64),
            "quart {x}"
        );
    }
}
