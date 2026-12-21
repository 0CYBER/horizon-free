use super::*;
use horizon_core::position::BlockPos;
use horizon_core::random::{LegacyRandom, LevelRandom, RandomSource};

#[test]
fn parse_random_tick_op_validates_pos_n_and_seed() {
    let parsed = parse_random_tick_op(&json!({
        "op": "random_tick",
        "pos": [12, 64, -8],
        "n": 7,
        "seed": 123456789_i64,
        "record": true,
    }))
    .unwrap();
    assert_eq!(
        parsed,
        RandomTickOp {
            pos: BlockPos::new(12, 64, -8),
            n: 7,
            seed: Some(123456789),
            record: true,
        }
    );

    let defaults = parse_random_tick_op(&json!({
        "op": "random_tick",
        "pos": [-30_000_000, -2032, 30_000_000],
    }))
    .unwrap();
    assert_eq!(
        defaults,
        RandomTickOp {
            pos: BlockPos::new(-30_000_000, -2032, 30_000_000),
            n: 1,
            seed: None,
            record: false,
        }
    );

    for invalid in [
        json!({"op": "random_tick"}),
        json!({"op": "random_tick", "pos": [1, 2]}),
        json!({"op": "random_tick", "pos": [1.5, 2, 3]}),
        json!({"op": "random_tick", "pos": [30_000_001, 0, 0]}),
        json!({"op": "random_tick", "pos": [0, 2032, 0]}),
        json!({"op": "random_tick", "pos": [0, -2033, 0]}),
        json!({"op": "random_tick", "pos": [0, 0, 0], "n": -1}),
        json!({"op": "random_tick", "pos": [0, 0, 0], "n": 4097}),
        json!({"op": "random_tick", "pos": [0, 0, 0], "n": "1"}),
        json!({"op": "random_tick", "pos": [0, 0, 0], "seed": 1.5}),
        json!({"op": "random_tick", "pos": [0, 0, 0], "seed": null}),
    ] {
        assert!(
            parse_random_tick_op(&invalid).is_err(),
            "expected error for {invalid}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn seeded_random_tick_op_ticks_position_and_restores_level_random() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let level_seed = 987654321_i64;
        game.world.random = LevelRandom::for_level(LegacyRandom::new(level_seed));
        let expected_next = LevelRandom::for_level(LegacyRandom::new(level_seed)).next_long();

        let pos = BlockPos::new(5, 64, 5);
        assert!(game.run_command("setblock 5 64 5 minecraft:farmland[moisture=7]"));
        let before = game.world.block(pos.x, pos.y, pos.z);

        let op = parse_random_tick_op(&json!({
            "op": "random_tick",
            "pos": [pos.x, pos.y, pos.z],
            "n": 1,
            "seed": 42,
        }))
        .unwrap();
        game.run_random_tick_op(op).unwrap();

        assert_eq!(
            game.world.random.next_long(),
            expected_next,
            "seeded random_tick must not disturb the level random source"
        );
        assert_ne!(
            game.world.block(pos.x, pos.y, pos.z),
            before,
            "seeded random_tick should advance farmland moisture at the chosen position"
        );
    });
}
