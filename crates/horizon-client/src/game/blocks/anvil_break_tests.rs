//! `AnvilMenu.onTake` breaks a worn-out anvil with `Level.removeBlock(pos, false)`
//! (`AnvilMenu.java`, the `access.execute` lambda), a `setBlock` with
//! `UPDATE_ALL`: the neighbours' shape updates reach a falling block resting on
//! the anvil, which schedules its fall (`FallingBlock.updateShape`).
use crate::game::game_tests::tests::server_game;
use horizon_core::position::{BlockPos, ChunkPos};

#[test]
#[ignore = "daily"]
fn a_broken_anvil_lets_the_sand_on_it_fall() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
    assert!(game.run_command("setblock 2 100 2 minecraft:damaged_anvil"));
    // Stored straight into the chunk, so its placement schedules no tick of its own.
    let sand = game
        .pack
        .assets
        .registry
        .default_state("minecraft:sand")
        .unwrap();
    game.world.set(2, 101, 2, sand).unwrap();
    let block = game.res.behaviours().block(sand);
    let above = BlockPos::new(2, 101, 2);
    assert!(!game.block_ticks.has_block_tick(above, block));

    // AnvilBlock.damage wears it 12% of the uses; a damaged anvil breaks on the first.
    let broke = (0..1000).any(|_| game.anvil_used([2, 100, 2], false));
    assert!(broke, "the anvil never broke");
    assert_eq!(game.world.block(2, 100, 2), game.world.air);
    assert!(
        game.block_ticks.has_block_tick(above, block),
        "the sand on the broken anvil schedules no fall"
    );
}
