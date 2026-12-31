use super::*;
use horizon_client::{chunk::Chunk, motion::PlayerMotion};
use horizon_core::position::ChunkPos;
use std::sync::Arc;
fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h164-{:?}", std::thread::current().id()))
    );
    game.build_registries();
    game.set_allow_commands(true);

    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)).unwrap());
    game.creative = true;
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("tick freeze"));
    assert!(game.run_command("fill 0 198 0 15 199 15 stone"));
    test(&mut game);
}

fn instrument(game: &Game<'_>, x: i32, z: i32) -> String {
    let state = game
        .pack
        .assets
        .registry
        .state(game.world.block(x, 200, z))
        .unwrap();
    assert_eq!(state.name, "minecraft:note_block");
    state.properties["instrument"].clone()
}

#[test]
#[ignore = "daily"]
fn ordinary_fill_normalizes_a_note_block_against_real_stone() {
    with_game(|game| {
        let clock = game.world.game_time;
        assert!(
            game.world.chunks.contains_key(&(0, 0)),
            "actual fill chunk is resident"
        );
        assert!(game.run_command("execute if block 4 199 4 stone"));
        assert!(game.run_command("execute if block 4 200 4 air"));
        assert!(game.run_command("setblock 8 200 4 note_block"));
        assert_eq!(
            instrument(game, 8, 4),
            "basedrum",
            "positive setblock counterpart"
        );
        assert!(game.run_command("fill 4 200 4 4 200 4 note_block"));
        assert_eq!(
            instrument(game, 4, 4),
            "basedrum",
            "actual registered fill must normalize instrument"
        );
        assert!(game.run_command("execute if block 4 200 4 note_block[note=0,powered=false]"));
        assert_eq!(game.world.game_time, clock);
    });
}

#[test]
#[ignore = "daily"]
fn an_existing_default_state_does_not_skip_note_normalization() {
    with_game(|game| {
        let clock = game.world.game_time;
        assert!(game.run_command("setblock 4 200 4 note_block strict"));
        assert_eq!(instrument(game, 4, 4), "harp");
        assert!(
            game.run_command("fill 4 200 4 4 200 4 note_block"),
            "valid fill changes existing harp to basedrum"
        );
        assert_eq!(instrument(game, 4, 4), "basedrum");
        assert_eq!(game.world.game_time, clock);
    });
}

#[test]
#[ignore = "daily"]
fn strict_explicit_and_filtered_out_inputs_keep_their_existing_contracts() {
    with_game(|game| {
        let clock = game.world.game_time;
        assert!(game.run_command("fill 4 200 4 4 200 4 note_block strict"));
        assert_eq!(instrument(game, 4, 4), "harp");
        assert!(game.run_command("fill 8 200 4 8 200 4 note_block[instrument=banjo,note=7]"));
        assert_eq!(instrument(game, 8, 4), "banjo");
        assert!(game.run_command("execute if block 8 200 4 note_block[note=7,powered=false]"));
        assert!(game.run_command("fill 12 200 4 12 200 4 note_block[instrument=harp,note=7]"));
        assert_eq!(instrument(game, 12, 4), "harp");
        assert!(!game.run_command("fill 4 200 4 4 200 4 note_block[instrument=banjo] keep"));
        assert!(
            !game.run_command("fill 4 200 4 4 200 4 note_block[instrument=banjo] replace glass")
        );
        assert_eq!(instrument(game, 4, 4), "harp");
        assert_eq!(game.world.game_time, clock);
    });
}
