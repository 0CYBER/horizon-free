use super::*;
use crate::vanillagen::ahead::{NewWorld, announce};

const PRESET: &str = "minecraft:normal";
const OVERWORLD: &str = "minecraft:overworld";

/// The chunks made while a server starts are the ones its world would have made, and only the
/// world they were made for gets them.
#[test]
#[ignore = "daily"]
fn chunks_made_ahead_are_the_worlds_own() {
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
    let resources = TerrainResources {
        data: None,
        dir: &root.join("worldgen"),
        registry: &assets.registry,
        biomes: &biomes,
        item_data: &item_data,
    };
    let open = |seed| {
        VanillaTerrain::for_world(resources, seed, PRESET, OVERWORLD, true).expect("terrain")
    };
    let make_ahead = |seed| {
        let data = shared_resource_data(resources, &WorldgenOverrides::default()).expect("data");
        announce(NewWorld {
            seed,
            preset: PRESET.into(),
            structures: true,
            radius: 1,
        })
        .start(data);
    };

    let alone = open(12345);
    make_ahead(12345);
    let world = open(12345);
    let ahead = world.ahead.as_ref().expect("the chunks made ahead");
    let origin = alone.origin().expect("origin");
    assert_eq!(world.origin().expect("origin"), origin);
    let (mut own, mut given) = (alone.worker(), world.worker());
    assert_eq!(ahead.made(), 5);
    for (dx, dz) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
        let (x, z) = (origin.x + dx, origin.z + dz);
        let expected = alone.saved_proto(&alone.proto(&mut own, x, z)).unwrap();
        let actual = world.saved_proto(&world.proto(&mut given, x, z)).unwrap();
        for y in expected.column.min_y()..expected.column.max_y() {
            for (bx, bz) in (0..256).map(|i| (i % 16, i / 16)) {
                assert_eq!(
                    actual.column.block(bx, y, bz),
                    expected.column.block(bx, y, bz),
                    "{x} {z}: {bx} {y} {bz}"
                );
            }
        }
    }
    assert_eq!(ahead.made(), 0, "all handed out");

    make_ahead(12345);
    assert!(open(54321).ahead.is_none(), "another seed");
    assert!(open(12345).ahead.is_none(), "over with the first world");
}
