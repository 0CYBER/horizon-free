//! `level.regenerate_chunks` through the public handle: a literal test for each refusal, and one real regeneration
//! from a seeded generator.

use super::native_chunk_regen::REGEN_MAX;
use super::native_entity_refs::tests::{with_client_game, with_game};
use horizon_client::chunk::Chunk;
use horizon_client::vanillagen::{TerrainResources, VanillaTerrain};
use mod_api::{LevelRef, RegenRefusal, WorldEpoch};
use std::sync::Arc;

fn stale(level: LevelRef) -> LevelRef {
    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension())
}

fn seeded_terrain(game: &mut super::Game<'_>, seed: i64) {
    let directory = game.options.resources.join("worldgen");
    let terrain = VanillaTerrain::for_dimension(
        TerrainResources {
            data: Some(&game.pack.data_changes),
            dir: &directory,
            registry: &game.pack.assets.registry,
            biomes: game.res.biomes(),
            item_data: &game.res.core.item_data,
        },
        seed,
        "minecraft:overworld",
    )
    .unwrap();
    game.end.set_locator(Some(Arc::new(terrain)));
}

/// A chunk that is not loaded, more chunks than a call takes, and a level with no generator are refused whole.
#[test]
#[ignore = "daily"]
fn regeneration_refuses_what_it_cannot_do_by_name() {
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        game.world
            .chunks
            .insert((100, 100), Arc::new(Chunk::empty(100, 100)));
        game.end.set_locator(None);
        assert_eq!(
            level.regenerate_chunks(game, &[[100, 100]]),
            Err(RegenRefusal::NoGenerator)
        );
        seeded_terrain(game, 42);
        assert_eq!(
            level.regenerate_chunks(game, &[[100, 100], [400, 400]]),
            Err(RegenRefusal::NotLoaded)
        );
        let many: Vec<[i32; 2]> = (0..=REGEN_MAX as i32).map(|i| [1000 + i, 0]).collect();
        assert_eq!(
            level.regenerate_chunks(game, &many),
            Err(RegenRefusal::TooManyChunks {
                asked: REGEN_MAX as u32 + 1,
                max: REGEN_MAX as u32
            })
        );
        assert_eq!(
            stale(level).regenerate_chunks(game, &[[100, 100]]),
            Err(RegenRefusal::Stale)
        );
        assert_eq!(level.regenerate_chunks(game, &[]), Ok(0));
    });
}

/// Another level than the one in place is `NotInPlace`.
#[test]
#[ignore = "daily"]
fn another_level_is_not_in_place() {
    with_game(|game| {
        let overworld = game.level("minecraft:overworld").unwrap();
        game.enter_level(super::Dim::Nether).unwrap();
        assert_eq!(
            overworld.regenerate_chunks(game, &[[0, 0]]),
            Err(RegenRefusal::NotInPlace)
        );
    });
}

/// On a client it is `Client`.
#[test]
#[ignore = "daily"]
fn a_client_cannot_regenerate() {
    with_client_game(|game| {
        let level = LevelRef::new(WorldEpoch::new(0), game.dim.key());
        assert_eq!(
            level.regenerate_chunks(game, &[[0, 0]]),
            Err(RegenRefusal::Client)
        );
    });
}

/// An empty chunk is replaced by the generator's own terrain: stone far below the surface, the same on a second
/// regeneration (same seed), and the chunk and its ring are queued to be lit and sent again.
#[test]
#[ignore = "daily"]
fn a_regenerated_chunk_is_the_generators_terrain() {
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        seeded_terrain(game, 42);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.world.block_log = Some(Vec::new());
        game.world.dirty_light.clear();
        game.world.bulk_log.clear();
        assert_eq!(level.regenerate_chunks(game, &[[0, 0]]), Ok(1));
        let air = game.world.air;
        let first: Vec<u32> = (0..16)
            .map(|x| game.world.chunks.get(&(0, 0)).unwrap().get(x, -50, 3))
            .collect();
        assert!(first.iter().all(|&s| s != air.0), "solid at y=-50");
        assert!(game.world.bulk_log.contains(&(0, 0)));
        assert!(game.world.dirty_light.contains(&(0, 0)));
        assert_eq!(level.regenerate_chunks(game, &[[0, 0]]), Ok(1));
        let second: Vec<u32> = (0..16)
            .map(|x| game.world.chunks.get(&(0, 0)).unwrap().get(x, -50, 3))
            .collect();
        assert_eq!(first, second);
    });
}
