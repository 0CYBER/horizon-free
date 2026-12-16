//! What a criterion's `player` and `entity` conditions see of the player and of a mob: their
//! scores (`EntityHasScoreCondition`) and the player's known movement (`MovementPredicate`).
use super::*;
use horizon_client::chunk::Chunk;
use serde_json::json;

/// A game with the local player at `at` on an empty chunk, commands allowed, and one advancement
/// per `(name, trigger, conditions)` as its whole tree.
fn with_criteria(
    dir: &str,
    criteria: &[(&str, &str, Value)],
    at: Vec3,
    test: impl FnOnce(&mut Game<'_>),
) {
    let scratch = std::env::current_dir().unwrap().join(dir);
    let folder = scratch.join("data/probe/advancement");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, trigger, conditions) in criteria {
        let advancement =
            json!({"criteria": {"c": {"trigger": trigger, "conditions": conditions}}});
        std::fs::write(folder.join(format!("{name}.json")), advancement.to_string()).unwrap();
    }
    let tree = Arc::new(Tree::load(&scratch.join("data")));
    let _ = std::fs::remove_dir_all(&scratch);
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
        game.previous_position = at;
        game.set_allow_commands(true);
        game.adv.tree = tree;
        game.adv.loaded = true;
        game.adv.progress = Progress::default();
        test(game);
    });
}

fn granted(game: &Game<'_>, name: &str) -> bool {
    game.adv.progress.has(&format!("probe:{name}"), "c")
}

fn scores(scores: Value) -> Value {
    json!({"type": "minecraft:entity_scores", "entity": "this", "scores": scores})
}

/// `EntityHasScoreCondition.test` in a `tick` criterion's `player` condition: every listed
/// objective must exist and hold a score for the player's name within its range.
#[test]
#[ignore = "daily"]
fn a_tick_criterion_tests_the_players_scores() {
    let criteria = [
        ("in_range", "minecraft:tick", json!({"player": scores(json!({"probe": {"min": 1, "max": 3}}))})),
        ("exact", "minecraft:tick", json!({"player": scores(json!({"probe": 2}))})),
        ("above", "minecraft:tick", json!({"player": scores(json!({"probe": {"min": 5}}))})),
        ("missing_objective", "minecraft:tick", json!({"player": scores(json!({"absent": {"min": 0}}))})),
    ];
    with_criteria("criterion-scores-player", &criteria, Vec3::new(0.5, 64.0, 0.5), |game| {
        assert!(game.run_command("scoreboard objectives add probe dummy"));
        // An objective without the player's score fails even an open range.
        game.tick_advancements();
        assert!(!granted(game, "in_range"), "no score yet");
        assert!(game.run_command("scoreboard players set @s probe 2"));
        game.tick_advancements();
        assert!(granted(game, "in_range"));
        assert!(granted(game, "exact"));
        assert!(!granted(game, "above"));
        assert!(!granted(game, "missing_objective"));
    });
}

/// The condition written as a predicate file's bare id (`Holder<LootItemCondition>` by
/// reference), alone on its trigger: the player's scores are read for it too.
#[test]
#[ignore = "daily"]
fn a_criterion_naming_a_scores_predicate_by_id_reads_the_players_scores() {
    let criteria = [(
        "by_id",
        "minecraft:tick",
        json!({"player": "probe:scored"}),
    )];
    with_criteria("criterion-scores-by-id", &criteria, Vec3::new(0.5, 64.0, 0.5), |game| {
        game.fns
            .store
            .predicates
            .insert("probe:scored".into(), scores(json!({"probe": {"min": 2}})));
        assert!(game.run_command("scoreboard objectives add probe dummy"));
        game.tick_advancements();
        assert!(!granted(game, "by_id"), "no score yet");
        assert!(game.run_command("scoreboard players set @s probe 2"));
        game.tick_advancements();
        assert!(granted(game, "by_id"));
    });
}

/// The same condition in a mob's `entity` condition reads the mob's scores, kept under its UUID.
#[test]
#[ignore = "daily"]
fn an_entity_criterion_tests_the_mobs_scores() {
    let criteria = [
        ("mob_scored", "minecraft:summoned_entity", json!({"entity": scores(json!({"probe": {"min": 2}}))})),
    ];
    with_criteria("criterion-scores-mob", &criteria, Vec3::new(0.5, 64.0, 0.5), |game| {
        assert!(game.run_command("scoreboard objectives add probe dummy"));
        game.build_registries();
        game.block_ticks
            .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command(
            "summon pig 4.5 64 4.5 {UUID:[I;24863,0,0,1],NoAI:1b,NoGravity:1b}"
        ));
        let pig = "0000611f-0000-0000-0000-000000000001";
        let view = |game: &Game<'_>| {
            let m = game.mobs.iter().find(|m| m.kind.id == "minecraft:pig").unwrap();
            game.mob_entity(m)
        };
        let unscored = view(game);
        game.trigger_entity("minecraft:summoned_entity", "entity", &unscored);
        assert!(!granted(game, "mob_scored"), "the pig has no score");
        assert!(game.run_command(&format!("scoreboard players set {pig} probe 1")));
        let low = view(game);
        game.trigger_entity("minecraft:summoned_entity", "entity", &low);
        assert!(!granted(game, "mob_scored"), "1 is below the range");
        assert!(game.run_command(&format!("scoreboard players set {pig} probe 2")));
        let scored = view(game);
        game.trigger_entity("minecraft:summoned_entity", "entity", &scored);
        assert!(granted(game, "mob_scored"));
    });
}

/// `MovementPredicate.matches` on the player: its known movement (what it moved this tick) times
/// 20 per axis, its squared speeds against squared bounds, and its fall distance.
#[test]
#[ignore = "daily"]
fn a_tick_criterion_tests_the_players_movement() {
    let movement = |m: Value| {
        json!({"player": {"type": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:movement": m}}})
    };
    let criteria = [
        // A move of (0.3, -0.2, 0.4) a tick is (6, -4, 8) a second: horizontally 10, in all
        // sqrt(116) = 10.77.
        ("axes", "minecraft:tick", movement(json!({"x": {"min": 5.99, "max": 6.01}, "y": {"min": -4.01, "max": -3.99}, "z": {"min": 7.99, "max": 8.01}}))),
        ("horizontal", "minecraft:tick", movement(json!({"horizontal_speed": {"min": 9.99, "max": 10.01}}))),
        ("speed", "minecraft:tick", movement(json!({"speed": {"min": 10.7, "max": 10.8}}))),
        ("vertical", "minecraft:tick", movement(json!({"vertical_speed": {"min": 3.99, "max": 4.01}}))),
        ("fall", "minecraft:tick", movement(json!({"fall_distance": {"min": 2.5}}))),
        ("too_fast", "minecraft:tick", movement(json!({"speed": {"min": 11}}))),
        ("still", "minecraft:tick", movement(json!({"speed": {"max": 0}}))),
    ];
    let from = Vec3::new(0.5, 70.0, 0.5);
    with_criteria("criterion-movement-player", &criteria, from, |game| {
        let p = game.player.as_mut().unwrap();
        p.position = Vec3::new(0.8, 69.8, 0.9);
        p.fall_distance = 3.0;
        game.tick_advancements();
        for name in ["axes", "horizontal", "speed", "vertical", "fall"] {
            assert!(granted(game, name), "{name}");
        }
        assert!(!granted(game, "too_fast"));
        assert!(!granted(game, "still"));
        // A tick without a move: no known movement.
        game.previous_position = game.player.as_ref().unwrap().position;
        game.tick_advancements();
        assert!(granted(game, "still"));
    });
}
