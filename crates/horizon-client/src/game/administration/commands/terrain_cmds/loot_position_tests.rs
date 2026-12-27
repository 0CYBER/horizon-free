use crate::game::Game;

#[test]
#[ignore = "daily"]
fn actual_loot_replacement_retains_the_emitted_zero_slot() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();

    game.set_allow_commands(true);
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("setblock 4 200 4 chest"));
    let slot = |game: &mut Game<'_>, i| {
        game.slot_get(&crate::game::commands::items::Slot::Block([4, 200, 4], i))
    };
    let reset = |game: &mut Game<'_>| {
        assert!(game.run_command("item replace block 4 200 4 container.0 with diamond 3"));
        assert!(game.run_command("item replace block 4 200 4 container.1 with emerald 4"));
        assert!(game.run_command("item replace block 4 200 4 container.2 with gold_ingot 5"));
        assert_eq!(
            slot(game, 0).map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:diamond".into(), 3))
        );
        assert_eq!(
            slot(game, 1).map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:emerald".into(), 4))
        );
    };
    let table = |counts: &[i32]| {
        serde_json::json!({"pools":counts.iter().map(|count| serde_json::json!({
        "rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
            "modifier":{"type":"minecraft:set_count","count":count}}]
    })).collect::<Vec<_>>()})
        .to_string()
    };
    let time = game.world.game_time;
    reset(&mut game);
    assert!(game.run_command(&format!(
        "loot replace block 4 200 4 container.0 loot {}",
        table(&[1])
    )));
    assert_eq!(
        slot(&mut game, 0).map(|s| (s.item.to_string(), s.count)),
        Some(("minecraft:iron_ingot".into(), 1))
    );
    reset(&mut game);
    assert!(game.run_command(&format!(
        "loot replace block 4 200 4 container.0 loot {}",
        table(&[0, 1])
    )));
    assert!(
        slot(&mut game, 0).is_none(),
        "the emitted zero occupies and clears slot0"
    );
    assert_eq!(
        slot(&mut game, 1).map(|s| (s.item.to_string(), s.count)),
        Some(("minecraft:iron_ingot".into(), 1))
    );
    assert_eq!(slot(&mut game, 2).unwrap().count, 5);
    reset(&mut game);
    assert!(game.run_command(&format!(
        "loot replace block 4 200 4 container.0 2 loot {}",
        table(&[])
    )));
    assert!(slot(&mut game, 0).is_none());
    assert!(slot(&mut game, 1).is_none());
    assert_eq!(slot(&mut game, 2).unwrap().count, 5);
    assert_eq!(game.world.game_time, time);
}
