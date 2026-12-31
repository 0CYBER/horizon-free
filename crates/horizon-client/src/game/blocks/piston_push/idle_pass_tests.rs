use super::h255_mob_piston_ground_tests::with_game;

/// What the moving pistons and the blocks of a piston's row look like after each of 14 ticks of a piston that
/// is powered on tick 2 and unpowered on tick 8, with the level pass of `tick_moving_pistons` skipped while no
/// piston moves (`full` false) or always built (`full` true). Each run has a thread of its own, so its game
/// directory is its own.
fn run(full: bool) -> Vec<String> {
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        with_game(|game| {
            for cmd in [
                "gamerule spawn_mobs false",
                "gamerule random_tick_speed 0",
                "gamerule advance_time false",
                "setblock 3 201 4 piston[facing=east]",
                "setblock 4 201 4 stone",
            ] {
                assert!(game.run_command(cmd), "{cmd}");
            }
            for tick in 0..14 {
                match tick {
                    2 => assert!(game.run_command("setblock 3 201 5 redstone_block")),
                    8 => assert!(game.run_command("setblock 3 201 5 air")),
                    _ => {}
                }
                game.world.game_time += 1;
                game.update_chunk_tickets();
                game.tick_blocks().unwrap();
                if full {
                    game.tick_moving_pistons_full().unwrap();
                } else {
                    game.tick_moving_pistons().unwrap();
                }
                let moving: Vec<_> = game
                    .block_ticks
                    .moving_pistons
                    .iter()
                    .map(|(p, m)| (p.x, p.y, p.z, m.progress.to_bits()))
                    .collect();
                let row: Vec<_> = (3..=6).map(|x| game.world.block(x, 201, 4)).collect();
                seen.push(format!("moving {moving:?} row {row:?}"));
            }
        });
        seen
    })
    .join()
    .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_level_pass_skipped_for_idle_pistons_leaves_what_the_full_pass_leaves() {
    let skipped = run(false);
    assert_eq!(skipped, run(true));
    assert!(skipped[0].contains("moving []"), "{}", skipped[0]);
    assert!(
        skipped.iter().any(|tick| tick.contains("moving [(")),
        "the piston moved"
    );
}
