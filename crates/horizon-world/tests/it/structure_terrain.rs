//! Both provider and ordinary terrain can supply the first stronghold search.
//! Run in the integration binary so registration cannot affect the library tests.
use horizon_core::position::ChunkPos;
use horizon_world::{
    level::data::load_registry,
    worldgen::{
        generator::{GeneratorData, OverworldGenerator},
        structure_terrain::{Answer, Column, Provider, Request, Terrain, register, unregister},
    },
};
use std::{path::PathBuf, sync::Arc};

struct Ocean;
impl Terrain for Ocean {
    fn column(&self, _: i32, _: i32) -> Column {
        Column::with_water(44, 63, "minecraft:deep_ocean")
    }
}
impl Provider for Ocean {
    fn answer(&self, request: &Request<'_>) -> Answer {
        if request.seed() == 1234 && request.chunk().x < 0 {
            Answer::Terrain(Arc::new(Ocean))
        } else {
            Answer::Vanilla
        }
    }
}

#[test]
#[ignore = "daily"]
fn stronghold_rings_keep_the_first_terrain() {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.3")
        });
    let registry = Box::leak(Box::new(load_registry(&root).unwrap()));
    let west = ChunkPos::new(-100, -125);
    let east = ChunkPos::new(131, -12);
    let positions = |first: ChunkPos, locate: bool| {
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let generator = OverworldGenerator::new(data, 1234).unwrap();
        let mut worker = generator.worker();
        if first == west && !locate {
            let calls = std::cell::Cell::new(0);
            let stopped = worker.ring_positions_while("minecraft:strongholds", &|| {
                calls.set(calls.get() + 1);
                calls.get() == 1
            });
            assert!(stopped.is_none());
        }
        if locate {
            let _ = worker.locate(&["minecraft:mineshaft".into()], [0, 64, 0], 0);
        }
        worker.structure_starts(first);
        worker.structure_starts(if first == east { west } else { east });
        let rings = worker.ring_positions("minecraft:strongholds").unwrap();
        [rings[0], rings[1]]
    };

    // With no preferred biome both searches stay at their original centres.
    // The two resolved positions on vanilla terrain come from the 26.3 oracle.
    let centres = [ChunkPos::new(-99, -131), ChunkPos::new(124, -16)];
    register("test:western-ocean", Arc::new(Ocean));
    let ocean = positions(west, false);
    let margin = positions(ChunkPos::new(-86, -125), false);
    let vanilla = positions(east, false);
    let located = positions(west, true);
    unregister("test:western-ocean");
    assert_eq!(ocean, centres);
    assert_eq!(margin, centres);
    assert_eq!(vanilla, [west, east]);
    assert_eq!(located, [west, east]);
}
