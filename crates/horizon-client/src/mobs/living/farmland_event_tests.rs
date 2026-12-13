use super::*;
use horizon_core::random::{EntityRandom, LegacyRandom};
#[test]
#[ignore = "daily"]
fn a_mob_trampling_farmland_posts_block_change_from_it() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let state = registry.default_state("minecraft:farmland").unwrap();
            world.set(0, 0, 0, state).unwrap();
        },
        |w, types| {
            let dirt = w.registry.default_state("minecraft:dirt").unwrap();
            let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
            let mut mob = Mob::new(7, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
            mob.fall_distance = 5.0;
            let mut events = Vec::new();
            let mut damage = crate::health::TestLevel::new(0);
            mob.fall_on_block(w, &mut damage.level(), &mut events);
            // The write, then the event the rule posts for it.
            assert!(
                matches!(
                    events.as_slice(),
                    [
                        MobEvent::SetBlock {
                            pos: [0, 0, 0],
                            state,
                        },
                        MobEvent::LandingGameEvent {
                            event: "minecraft:block_change",
                            at: [0, 0, 0],
                            source: Some(7),
                            state: affected,
                        },
                        ..
                    ] if *state == dirt && *affected == dirt
                ),
                "{events:?}"
            );
        },
    );
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
}

/// `FarmlandBlock.fallOn` rolls `level.getRandom().nextFloat() < fallDistance - 0.5`:
/// the level seed 4096 first draws ≈0.098 (tramples at a fall of 1), where the
/// mob seed 0 first draws ≈0.731 (would not). The landing must draw the level's
/// random and leave the mob's own untouched.
#[test]
#[ignore = "daily"]
fn a_mob_landing_on_farmland_rolls_the_level_random() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let state = registry.default_state("minecraft:farmland").unwrap();
            world.set(0, 0, 0, state).unwrap();
        },
        |w, types| {
            let dirt = w.registry.default_state("minecraft:dirt").unwrap();
            let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
            let mut mob = Mob::with_random(
                7,
                kind,
                Vec3::new(0.5, 1.0, 0.5),
                0.0,
                EntityRandom::own(LegacyRandom::new(0)),
            );
            mob.fall_distance = 1.0;
            let mut damage = crate::health::TestLevel::new(4096);
            let mob_random = mob.random.state();
            let level_random = damage.random().state();
            let mut events = Vec::new();
            mob.fall_on_block(w, &mut damage.level(), &mut events);
            assert_eq!(
                mob.random.state(),
                mob_random,
                "the landing drew the mob's own random"
            );
            assert_ne!(
                damage.random().state(),
                level_random,
                "the landing drew nothing from the level's random"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::SetBlock {
                        pos: [0, 0, 0],
                        state,
                    } if *state == dirt
                )),
                "{events:?}"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `TurtleEggBlock.fallOn` -> `destroyEgg` rolls `level.getRandom().nextInt(3) == 0`
/// (and `decreaseEggs` pitches the break sound from the same random): the level
/// seed 0 first draws 0 (breaks), where the mob seed 2 first draws 1 (would
/// not). The landing must draw the level's random and leave the mob's own
/// untouched.
#[test]
#[ignore = "daily"]
fn a_mob_landing_on_turtle_eggs_rolls_the_level_random() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let state = registry.default_state("minecraft:turtle_egg").unwrap();
            world.set(0, 0, 0, state).unwrap();
        },
        |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
            let mut mob = Mob::with_random(
                7,
                kind,
                Vec3::new(0.5, 1.0, 0.5),
                0.0,
                EntityRandom::own(LegacyRandom::new(2)),
            );
            mob.fall_distance = 3.0;
            let mut damage = crate::health::TestLevel::new(0);
            let mob_random = mob.random.state();
            let level_random = damage.random().state();
            let mut events = Vec::new();
            mob.fall_on_block(w, &mut damage.level(), &mut events);
            assert_eq!(
                mob.random.state(),
                mob_random,
                "the landing drew the mob's own random"
            );
            assert_ne!(
                damage.random().state(),
                level_random,
                "the landing drew nothing from the level's random"
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::SetBlock { pos: [0, 0, 0], .. })),
                "{events:?}"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}
