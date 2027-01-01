use super::*;

#[test]
#[ignore = "daily"]
fn restored_proto_keeps_saved_biomes_when_saved_again_and_finished() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"),
    );
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .expect("biomes");
    let item_data = crate::test_resources::item_data(
        &root,
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    let terrain = VanillaTerrain::new(
        TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        12345,
    )
    .expect("terrain");
    let mut worker = terrain.worker();
    let mut proto = terrain.proto(&mut worker, 0, 0);
    let mut saved = terrain.saved_proto(&proto).expect("generated proto");
    let missing = biomes.saved_id("missing:proto_biome");
    let forest = biomes.id("minecraft:forest");
    for (i, section) in saved.column.sections.iter_mut().enumerate() {
        let section = Arc::make_mut(section);
        section.biomes = PalettedContainer::new(BIOME_STRATEGY, u32::from(missing));
        section.biomes.set(i % 64, u32::from(forest));
    }
    let expected = saved.column.clone();
    terrain.restore_proto(&mut proto, saved);
    let resaved = terrain.saved_proto(&proto).expect("restored proto");
    let finished = terrain.finish(proto);
    for column in [&resaved.column, &finished] {
        for y in (expected.min_y()..expected.max_y()).step_by(4) {
            for z in (0..16).step_by(4) {
                for x in (0..16).step_by(4) {
                    assert_eq!(column.biome(x, y, z), expected.biome(x, y, z));
                }
            }
        }
    }
    assert_eq!(
        biomes.saved_name(finished.biome(4, expected.min_y(), 0)),
        "missing:proto_biome"
    );
}

/// A chunk made in place of one that did not read stays marked through decoration, in what is
/// saved of it before it is finished and once it is, and its neighbours are not.
#[test]
#[ignore = "daily"]
fn a_stand_in_stays_one_until_it_is_finished() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources"),
    );
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .expect("biomes");
    let item_data = crate::test_resources::item_data(
        &root,
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    let terrain = VanillaTerrain::new(
        TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        12345,
    )
    .expect("terrain");
    let mut worker = terrain.worker();
    let mut region: [Proto; 9] = std::array::from_fn(|i| {
        let i = i as i32;
        terrain.proto(&mut worker, i % 3 - 1, i / 3 - 1)
    });
    terrain.mark_stand_in(&mut region[4]);
    terrain.decorate(&mut worker, &mut region);
    for (i, proto) in region.into_iter().enumerate() {
        let saved = terrain.saved_proto(&proto).expect("a generated proto");
        assert_eq!(saved.column.stand_in, i == 4, "saved proto {i}");
        assert_eq!(terrain.finish(proto).stand_in, i == 4, "chunk {i}");
    }
}

/// Records a build of December 2026 saved again are told from sound ones whatever biome comes first
/// in the table: here the level has it at its floor, and in one section beside another.
#[test]
fn a_record_moved_over_the_tables_first_biome_is_told_from_a_sound_one() {
    let (first, forest, desert) = ([0; 64], [1; 64], [2; 64]);
    let mut both = first;
    both[21] = 1;
    for generated in [
        vec![first, forest, desert],
        vec![first, first, forest],
        vec![forest, first, desert],
        vec![both, desert, forest],
    ] {
        let saved = |moved: usize| -> Vec<PalettedContainer> {
            let filled = std::iter::repeat_n(&first, moved).chain(&generated);
            filled
                .take(3)
                .map(|values| PalettedContainer::from_values(BIOME_STRATEGY, values))
                .collect()
        };
        // The block biomes as they were made from `generated`, but for the blocks' zoom.
        let block = |i: usize, [x, y, z]: [i32; 3]| {
            generated[i][(y >> 2 << 4 | z >> 2 << 2 | x >> 2) as usize]
        };
        let too_high = |saved: &[PalettedContainer], step| {
            noise_biomes_saved_too_high(saved, step, block, || generated.clone())
        };
        for times in 1..=3 {
            assert!(too_high(&saved(times), 1), "{generated:?} {times}");
        }
        assert!(!too_high(&saved(0), 1), "{generated:?}");
        assert!(!too_high(&saved(1), 0), "{generated:?}: the column's floor");
        let mut other = saved(1);
        other[2] = saved(0)[2].clone();
        assert!(!too_high(&other, 1), "{generated:?}: not the generator's");
    }
}
