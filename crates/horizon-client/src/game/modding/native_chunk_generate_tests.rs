//! `level.generate_chunk` through the public handle: each refusal literally, and one real generation from a seeded
//! generator, also under another seed.

use super::native_entity_refs::tests::{with_client_game, with_game};
use horizon_client::vanillagen::{TerrainResources, VanillaTerrain};
use mod_api::{GenerateRefusal, LevelRef, WorldEpoch};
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

/// A level with no generator, a stale handle and another level than the one in place are refused by name.
#[test]
#[ignore = "daily"]
fn generation_refuses_what_it_cannot_do_by_name() {
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        game.end.set_locator(None);
        assert_eq!(
            level.generate_chunk(game, [0, 0], None),
            Err(GenerateRefusal::NoGenerator)
        );
        seeded_terrain(game, 42);
        assert_eq!(
            stale(level).generate_chunk(game, [0, 0], None),
            Err(GenerateRefusal::Stale)
        );
        let overworld = game.level("minecraft:overworld").unwrap();
        game.enter_level(super::Dim::Nether).unwrap();
        assert_eq!(
            overworld.generate_chunk(game, [0, 0], None),
            Err(GenerateRefusal::NotInPlace)
        );
    });
}

/// On a client it is `Client`.
#[test]
#[ignore = "daily"]
fn a_client_cannot_generate() {
    with_client_game(|game| {
        let level = LevelRef::new(WorldEpoch::new(0), game.dim.key());
        assert_eq!(
            level.generate_chunk(game, [0, 0], None),
            Err(GenerateRefusal::Client)
        );
    });
}

/// A chunk that is not loaded generates as the level's terrain, without changing the world; the level's own seed
/// gives the same blocks as none, and another seed gives other ones.
#[test]
#[ignore = "daily"]
fn a_generated_chunk_is_the_generators_terrain_and_the_world_is_untouched() {
    with_game(|game| {
        let level = game.level(game.dim.id()).unwrap();
        seeded_terrain(game, 42);
        assert!(!game.world.chunks.contains_key(&(0, 0)));
        let own = level.generate_chunk(game, [0, 0], None).unwrap();
        assert!(
            !game.world.chunks.contains_key(&(0, 0)),
            "nothing is loaded"
        );
        let height: i32 = own.len() as i32;
        assert!(height >= 24, "sections cover the build height: {height}");
        assert!(
            own.iter()
                .all(|s| s.blocks.len() == 4096 && s.biomes.len() == 64)
        );
        assert!(own.windows(2).all(|w| w[1].section_y == w[0].section_y + 1));
        assert_eq!(
            level.generate_chunk(game, [0, 0], Some(42)),
            Ok(own.clone())
        );
        let other = level.generate_chunk(game, [0, 0], Some(43)).unwrap();
        assert_ne!(own, other);
        assert_eq!(level.generate_chunk(game, [0, 0], Some(43)), Ok(other));
    });
}
