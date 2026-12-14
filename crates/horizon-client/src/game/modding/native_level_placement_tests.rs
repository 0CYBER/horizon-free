//! Player-free `LevelRef::block_break_effect`, `LevelRef::update_from_neighbour_shapes_typed`,
//! and `LevelRef::place_block` through the public level handle.

use super::native_entity_refs::tests::{with_client_game, with_game};
use mod_api::{BlockUpdateFlags, HostBlockStates, LevelWriteError, WorldEpoch};

fn api_state(game: &super::Game<'_>, name: &str) -> mod_api::BlockState {
    use super::api_values::TryIntoApi;
    game.pack
        .assets
        .registry
        .default_state(name)
        .unwrap()
        .try_into_api()
        .unwrap()
}

fn loaded(game: &mut super::Game<'_>) {
    game.options.dedicated = Some(Vec::new());
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
}

#[test]
#[ignore = "daily"]
fn level_block_break_effect_plays_without_writing_and_refuses_invalid_levels() {
    with_game(|game| {
        loaded(game);
        let level = game.level(game.dim.id()).unwrap();
        let stone = api_state(game, "minecraft:stone");
        let before = game.world.block(4, 70, 4);
        game.audio.capture = Some(Vec::new());

        assert_eq!(level.block_break_effect(game, [4, 70, 4], stone), Ok(()));
        assert_eq!(game.world.block(4, 70, 4), before, "nothing written");
        assert!(
            !game.audio.capture.as_ref().unwrap().is_empty(),
            "break sound played"
        );

        let stale =
            mod_api::LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(
            stale.block_break_effect(game, [4, 70, 4], stone),
            Err(LevelWriteError::Stale)
        );

        let overworld = game.level("minecraft:overworld").unwrap();
        game.enter_level(super::Dim::Nether).unwrap();
        assert_eq!(
            overworld.block_break_effect(game, [4, 70, 4], stone),
            Err(LevelWriteError::Unavailable)
        );
    });
    with_client_game(|game| {
        let level = mod_api::LevelRef::new(WorldEpoch::new(0), game.dim.key());
        let stone = api_state(game, "minecraft:stone");
        assert_eq!(
            level.block_break_effect(game, [4, 70, 4], stone),
            Err(LevelWriteError::Unavailable)
        );
    });
}

#[test]
#[ignore = "daily"]
fn level_update_from_neighbour_shapes_fits_fence_without_writing() {
    with_game(|game| {
        loaded(game);
        let level = game.level(game.dim.id()).unwrap();
        let stone = api_state(game, "minecraft:stone");
        let fence = api_state(game, "minecraft:oak_fence");
        let empty = game.world.block(4, 70, 4);

        assert_eq!(
            level.set_block(game, [5, 70, 4], stone, BlockUpdateFlags::CLIENTS),
            Ok(true)
        );

        let fitted = level
            .update_from_neighbour_shapes_typed(game, [4, 70, 4], fence)
            .unwrap();
        assert_eq!(game.world.block(4, 70, 4), empty, "nothing written");
        let states = game.block_states();
        assert_eq!(fitted.property(&states, "east"), Ok(Some("true")));
        assert_eq!(fitted.property(&states, "north"), Ok(Some("false")));
        assert_eq!(fitted.property(&states, "south"), Ok(Some("false")));
        assert_eq!(fitted.property(&states, "west"), Ok(Some("false")));

        let stale =
            mod_api::LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(
            stale.update_from_neighbour_shapes_typed(game, [4, 70, 4], fence),
            Err(LevelWriteError::Stale)
        );
    });
    with_client_game(|game| {
        let level = mod_api::LevelRef::new(WorldEpoch::new(0), game.dim.key());
        let fence = api_state(game, "minecraft:oak_fence");
        assert_eq!(
            level.update_from_neighbour_shapes_typed(game, [4, 70, 4], fence),
            Err(LevelWriteError::Unavailable)
        );
    });
}

#[test]
#[ignore = "daily"]
fn level_place_block_writes_and_runs_set_placed_by_without_a_player() {
    with_game(|game| {
        loaded(game);
        let level = game.level(game.dim.id()).unwrap();
        let bed_id = game
            .pack
            .assets
            .registry
            .default_state("minecraft:red_bed")
            .unwrap();
        let api_bed = api_state(game, "minecraft:red_bed");
        let stone = api_state(game, "minecraft:stone");

        assert_eq!(level.place_block(game, [2, 70, 2], api_bed, true), Ok(true));
        assert_eq!(game.world.block(2, 70, 2), bed_id);
        let head = game.world.block(2, 70, 1);
        let facts = game.res.facts();
        assert_eq!(
            facts.get(head).name,
            facts.get(bed_id).name,
            "the bed head was placed by setPlacedBy"
        );

        assert_eq!(level.place_block(game, [6, 70, 6], stone, false), Ok(true));
        assert_eq!(
            level.place_block(game, [6, 70, 6], stone, false),
            Ok(false),
            "unchanged block returns Ok(false)"
        );
        assert_eq!(
            level.place_block(game, [1600, 70, 1600], stone, true),
            Ok(false),
            "unloaded position returns Ok(false)"
        );

        let stale =
            mod_api::LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        assert_eq!(
            stale.place_block(game, [7, 70, 7], stone, true),
            Err(LevelWriteError::Stale)
        );
    });
    with_client_game(|game| {
        let level = mod_api::LevelRef::new(WorldEpoch::new(0), game.dim.key());
        let stone = api_state(game, "minecraft:stone");
        assert_eq!(
            level.place_block(game, [2, 70, 2], stone, true),
            Err(LevelWriteError::Unavailable)
        );
    });
}
