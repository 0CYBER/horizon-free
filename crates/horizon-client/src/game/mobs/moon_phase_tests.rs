//! The Nether and the End have no `minecraft:moon` timeline (`TimelineTagsProvider`:
//! `#minecraft:in_nether` and `#minecraft:in_end` hold only `#minecraft:universal`), so
//! `visual/moon_phase` keeps its `FULL_MOON` default there. The local difficulty, the
//! cat variant's moon check, the `moon_phase` item property and the surface slime
//! spawn chance therefore do not follow the Overworld clock outside the Overworld.
use crate::game::{Dim, Game, native_machines::tests::server_game};
use crate::mobs::spawn_rules::SpawnLevel;
use horizon_world::food::Difficulty;

/// `DifficultyInstance.calculateDifficulty` at normal difficulty with no inhabited
/// time: `total` overworld-clock ticks and the moon brightness.
fn effective(total: i64, moon: f32) -> f32 {
    let global = ((total as f32 - 72_000.0) / 1_440_000.0).clamp(0.0, 1.0) * 0.25;
    2.0 * (0.75 + global + (moon * 0.25).clamp(0.0, global))
}

/// `gameplay/surface_slime_spawn_chance` as natural spawning reads it.
fn slime_chance(game: &Game<'_>) -> f32 {
    game.mob_world_base(&[]).surface_slime_chance(0, 60, 0)
}

#[test]
#[ignore = "daily"]
fn the_nether_and_the_end_keep_a_full_moon_whatever_the_overworld_clock_says() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.world.health_rules.difficulty = Difficulty::Normal;
    let at = [8.5, 100.0, 8.5];
    // The loaded chunk the difficulty and the biome facts read: its middle, so the
    // biome zoom stays inside it.
    assert_eq!(game.dim, Dim::Overworld);
    game.world.day_time = 0;
    assert!(
        game.world.chunks.contains_key(&(0, 0)),
        "getCurrentDifficultyAt reads the moon only with the chunk loaded"
    );
    assert!(game.biome_facts(8, 100, 8).full_moon);

    // The Overworld follows its clock: a new moon at 102000 (phase 4), a third quarter
    // at 48000 (phase 2, half the light). No full-moon cat, no moon's share at all.
    for (clock, phase, moon) in [(102_000, 4, 0.0), (48_000, 2, 0.5)] {
        game.world.day_time = clock;
        assert!(
            !game.biome_facts(8, 100, 8).full_moon,
            "the Overworld at {clock}"
        );
        assert_eq!(game.with_item_level(|l| l.moon_phase), phase);
        assert_eq!(
            game.local_difficulty(at).effective,
            effective(clock, moon),
            "the Overworld at {clock}"
        );
        assert_eq!(slime_chance(&game), 0.5 * moon, "the Overworld at {clock}");
    }

    // The same clocks in the Nether and the End: a full moon all the time, so the
    // moon's share of the local difficulty is there whatever the clock says. Every
    // consumer is reported, not just the first to disagree.
    let mut wrong = Vec::new();
    for dim in [Dim::Nether, Dim::End] {
        game.dim = dim;
        for clock in [102_000, 48_000] {
            game.world.day_time = clock;
            if !game.biome_facts(8, 100, 8).full_moon {
                wrong.push(format!("{dim:?} at {clock}: no full-moon cat"));
            }
            let phase = game.with_item_level(|l| l.moon_phase);
            if phase != 0 {
                wrong.push(format!("{dim:?} at {clock}: moon_phase {phase}, want 0"));
            }
            let (got, want) = (game.local_difficulty(at).effective, effective(clock, 1.0));
            if got != want {
                wrong.push(format!(
                    "{dim:?} at {clock}: local difficulty {got}, want {want}"
                ));
            }
            let chance = slime_chance(&game);
            if chance != 0.0 {
                wrong.push(format!(
                    "{dim:?} at {clock}: surface slime chance {chance}, want 0"
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "the Nether and the End have no moon timeline:\n{wrong:#?}"
    );
}

/// `getCurrentDifficultyAt` builds its difficulty on the server-wide overworld
/// clock (`getOverworldClockTime`), not the level's own clock: long overworld
/// play raises the global scale in the End even though the End clock sits at
/// its own small total.
#[test]
#[ignore = "daily"]
fn local_difficulty_in_the_end_runs_on_the_overworld_clock() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.world.health_rules.difficulty = Difficulty::Normal;
    let at = [8.5, 100.0, 8.5];
    game.world.day_time = 400_000;
    game.enter_level(Dim::End).unwrap();
    assert_eq!(game.command_clock_time("minecraft:overworld"), 400_000);
    // The End's own clock is near zero, and its moon is full (no moon
    // timeline there), so only the overworld total can move the scale.
    game.world.day_time = 100;
    game.world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
    );
    assert_eq!(
        game.local_difficulty(at).effective,
        effective(400_000, 1.0),
        "the global scale follows the overworld clock into the End"
    );
}

/// A custom level whose dimension type has no timelines keeps its own moon: the
/// world's biome stored in the chunk sets `visual/moon_phase`, read through the
/// world's biome table in the level's registered environment. At the overworld
/// clock 48000 the Overworld timeline would give a third quarter, and no moon
/// at all would give a full moon; the biome's new moon gives none.
#[test]
#[ignore = "daily"]
fn a_custom_levels_biome_sets_its_moon() {
    let _levels = crate::game::world_loading::dimension_facts_test_lock();
    let previous_extra = Dim::snapshot_extras();
    Dim::add_extra("test:moonless_pocket");
    horizon_client::environment::Environment::set_level_attributes(vec![(
        "test:moonless_pocket".to_owned(),
        serde_json::json!({"timelines": []}),
    )]);
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.world.health_rules.difficulty = Difficulty::Normal;
    let at = [8.5, 100.0, 8.5];
    let biome_file =
        serde_json::json!({"attributes": {"minecraft:visual/moon_phase": "new_moon"}});
    let biomes = game
        .res
        .biomes()
        .with_packs([("test:moonless", &biome_file)]);
    let moonless = biomes.id("test:moonless");
    game.world_biomes = Some(std::sync::Arc::new(biomes));
    game.world_biomes_base = game.world_biomes.clone();
    game.world.chunks.mutate_chunk((0, 0), |chunk| {
        let chunk = std::sync::Arc::make_mut(chunk);
        let qy = (100 - chunk.min_y()) >> 2;
        chunk.set_biome_cell(8 >> 2, qy, 8 >> 2, moonless);
    });
    assert_eq!(
        game.world
            .chunks
            .get(&(0, 0))
            .map(|chunk| chunk.biome(8, 100, 8)),
        Some(moonless),
        "the chunk stores the world biome's id"
    );
    game.dim = Dim::from_id("test:moonless_pocket");
    game.world.day_time = 48_000;
    let got = game.local_difficulty(at).effective;
    horizon_client::environment::Environment::set_level_attributes(Vec::new());
    Dim::restore_extras(previous_extra);
    assert_eq!(
        got,
        effective(48_000, 0.0),
        "the custom biome's new moon, not the overworld timeline's third quarter"
    );
}

/// A level stem can write its dimension type out instead of naming one (a customised world preset
/// does). The level then reads that type's attributes, not those of the registered type that goes
/// by the level's name. This one leaves out its timelines and clock, so the level has neither.
#[test]
#[ignore = "daily"]
fn an_overworld_stems_inline_type_sets_its_clouds() {
    use horizon_client::environment::Environment;
    use horizon_world::dimension_type::DimensionFacts;
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let file = game.options.resources.join("data/minecraft/dimension_type/overworld.json");
    let mut inline: serde_json::Value =
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    inline["attributes"]["minecraft:visual/cloud_height"] = serde_json::json!(480.0);
    let fields = inline.as_object_mut().unwrap();
    assert!(fields.remove("timelines").is_some() && fields.remove("default_clock").is_some());
    let _levels = crate::game::world_loading::dimension_facts_test_lock();
    Environment::set_level_attributes(vec![("minecraft:overworld".to_owned(), inline)]);
    let root = game.options.resources.clone();
    let stack = game.reload_datapacks(false, &[]).unwrap();
    let tables = game.stage_world_tables(&stack, false, &root);
    Environment::set_level_attributes(Vec::new());
    game.world_tables = tables.unwrap().0;
    let clouds = |game: &Game<'_>, dim| {
        let (environment, _, _) = game.level_environment_in(&game.world, dim);
        environment.sample(&Default::default()).cloud_height
    };
    assert_eq!(clouds(&game, Dim::Overworld), 480.0);
    assert_eq!(clouds(&game, Dim::Nether), 192.33, "the Nether keeps its registered type");
    game.set_test_timelines(Dim::Overworld, Some(Vec::new()));
    assert_eq!(clouds(&game, Dim::Overworld), 480.0, "under a test's timelines as well");

    let key = horizon_core::LevelKey::parse("minecraft:overworld").unwrap();
    game.world_tables.as_ref().unwrap().bound.publish_level(key);
    let facts = DimensionFacts::of_level(key);
    let (timelines, clock) = (facts.timelines.clone(), facts.default_clock.clone());
    DimensionFacts::set_levels(Vec::new());
    assert_eq!((timelines, clock), (Vec::new(), None));
}
