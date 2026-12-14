use super::*;
use crate::mobs::Seen;
use horizon_core::random::{EntityRandom, LegacyRandom};
use std::sync::Arc;

fn floor_chunks(
    world: &mut crate::world::World,
    registry: &horizon_world::registry::BlockRegistry,
) {
    let stone = registry.default_state("minecraft:stone").unwrap();
    for cx in -3..=3 {
        for cz in -3..=3 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    for x in -40..=40 {
        for z in -40..=40 {
            world.set(x, 63, z, stone).unwrap();
        }
    }
}

fn mob_with_seed(types: &super::super::MobTypes, id: u32, kind: &str, at: Vec3, seed: i64) -> Mob {
    let mut m = Mob::new(id, Arc::new(types.types[kind].clone()), at, 0.0);
    m.random = EntityRandom::own(LegacyRandom::new(seed));
    m
}

/// `LivingEntity.aiStep` runs block walk and freezing before `pushEntities`
/// (cramming) and the water hurt, both with AI and without.
#[test]
#[ignore = "daily"]
fn a_wet_or_crammed_frozen_enderman_is_hurt_by_the_freeze_first() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            floor_chunks(world, registry);
            let snow = registry.default_state("minecraft:powder_snow").unwrap();
            world.set(0, 64, 0, snow).unwrap();
        },
        |w, types| {
            for no_ai in [false, true] {
                let mut wet =
                    mob_with_seed(types, 1, "minecraft:enderman", Vec3::new(0.5, 64.0, 0.5), 7);
                wet.no_ai = no_ai;
                wet.ai.ai_paused = true;
                wet.fluids.in_water = true;
                wet.ticks_frozen = crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE;
                wet.age = 40;
                let start_hp = wet.health;
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                ai_and_finish_tick(&mut wet, w, &mut level.level(), false, &mut events);
                assert_eq!(
                    wet.last_damage.map(|(d, _)| d.kind),
                    Some(DamageKind::Freeze),
                    "wet frozen enderman must take freeze before water (no_ai={no_ai})"
                );
                assert_eq!(wet.health, start_hp - 1.0, "no_ai={no_ai}");
                assert_eq!(wet.extra.counter2, 0, "freeze teleport settled inline");
            }

            let crowd: Vec<Seen> = (10..13)
                .map(|id| {
                    mob_with_seed(types, id, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5), 0)
                        .seen(None, &crate::items::Items::empty())
                })
                .collect();
            let crammed_world = MobWorld {
                others: &crowd,
                max_entity_cramming: 3,
                ..w.clone()
            };
            for no_ai in [false, true] {
                let mut teleported_before_cram = false;
                for seed in 0..40 {
                    let mut m = mob_with_seed(
                        types,
                        2,
                        "minecraft:enderman",
                        Vec3::new(0.5, 64.0, 0.5),
                        seed,
                    );
                    m.no_ai = no_ai;
                    m.ai.ai_paused = true;
                    m.ticks_frozen = crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE;
                    m.age = 40;
                    let start = m.position;
                    let mut level = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    ai_and_finish_tick(
                        &mut m,
                        &crammed_world,
                        &mut level.level(),
                        false,
                        &mut events,
                    );
                    assert_eq!(m.extra.counter2, 0, "teleport settled inline");
                    if m.position != start {
                        assert_eq!(
                            m.last_damage.map(|(d, _)| d.kind),
                            Some(DamageKind::Freeze),
                            "freeze must precede cramming (no_ai={no_ai}, seed={seed})"
                        );
                        teleported_before_cram = true;
                        break;
                    }
                }
                assert!(
                    teleported_before_cram,
                    "expected freeze teleport before cramming for some seed (no_ai={no_ai})"
                );
            }
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `Entity.baseTick` copies `isInPowderSnow` to `wasInPowderSnow` and clears
/// `isInPowderSnow`; `Mob.isSunBurnTick` reads `wasInPowderSnow`, so a zombie
/// that left powder snow last tick does not burn on this tick yet.
#[test]
#[ignore = "daily"]
fn a_zombie_out_of_powder_snow_since_last_tick_does_not_burn_yet() {
    let ran = crate::mobs::world::with_built_test_world(&[], floor_chunks, |w, types| {
        let mut day = w.clone();
        day.monsters_burn = true;
        for no_ai in [false, true] {
            let ignite_seed = (0..500)
                .find(|&seed| {
                    let mut z = mob_with_seed(
                        types,
                        1,
                        "minecraft:zombie",
                        Vec3::new(3.5, 64.0, 3.5),
                        seed,
                    );
                    z.no_ai = no_ai;
                    z.ai.ai_paused = true;
                    let mut level = crate::health::TestLevel::new(0);
                    tick(&mut z, &day, &mut level.level(), &mut Vec::new());
                    z.fire_ticks > 0
                })
                .expect("a zombie in plain daylight should ignite for some seed");

            let mut protected = mob_with_seed(
                types,
                2,
                "minecraft:zombie",
                Vec3::new(3.5, 64.0, 3.5),
                ignite_seed,
            );
            protected.no_ai = no_ai;
            protected.ai.ai_paused = true;
            protected.in_powder_snow = true;
            let mut level = crate::health::TestLevel::new(0);
            tick(&mut protected, &day, &mut level.level(), &mut Vec::new());
            assert_eq!(
                protected.fire_ticks, 0,
                "last tick's powder snow must keep zombie from burning (no_ai={no_ai})"
            );
            assert!(protected.was_in_powder_snow, "no_ai={no_ai}");
            assert!(!protected.in_powder_snow, "no_ai={no_ai}");
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// Freezing, cramming, block-walk hurts (cactus, campfire, sweet berry bush),
/// and queued `EntityWrite::Hurt` all settle enderman/shulker hurt teleports inline.
#[test]
#[ignore = "daily"]
fn freezing_cramming_block_walk_and_mod_hurts_teleport_inline() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            floor_chunks(world, registry);
            let cactus = registry.default_state("minecraft:cactus").unwrap();
            world.set(4, 64, 0, cactus).unwrap();
            let mut campfire = registry
                .state(registry.default_state("minecraft:campfire").unwrap())
                .unwrap()
                .clone();
            campfire.properties.insert("lit".into(), "true".into());
            world
                .set(8, 64, 0, registry.resolve(&campfire).unwrap())
                .unwrap();
            let mut bush = registry
                .state(
                    registry
                        .default_state("minecraft:sweet_berry_bush")
                        .unwrap(),
                )
                .unwrap()
                .clone();
            bush.properties.insert("age".into(), "2".into());
            world
                .set(12, 64, 0, registry.resolve(&bush).unwrap())
                .unwrap();
        },
        |w, types| {
            // 1. Freeze hurt settles inline.
            let mut freeze_moved = false;
            for seed in 0..40 {
                let mut m = mob_with_seed(
                    types,
                    1,
                    "minecraft:enderman",
                    Vec3::new(0.5, 64.0, 0.5),
                    seed,
                );
                m.in_powder_snow = true;
                m.ticks_frozen = crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE;
                m.age = 40;
                let start = m.position;
                let mut level = crate::health::TestLevel::new(0);
                freeze_tick(&mut m, w, &mut level.level(), &mut Vec::new());
                assert_eq!(m.extra.counter2, 0, "freeze must settle counter2");
                if m.position != start {
                    freeze_moved = true;
                    break;
                }
            }
            assert!(freeze_moved, "freeze hurt must teleport enderman inline");

            // 2. Cramming hurt settles inline for enderman and low-health shulker.
            let crowd: Vec<Seen> = (10..13)
                .map(|id| {
                    mob_with_seed(types, id, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5), 0)
                        .seen(None, &crate::items::Items::empty())
                })
                .collect();
            let crammed_world = MobWorld {
                others: &crowd,
                max_entity_cramming: 3,
                ..w.clone()
            };
            let mut cram_moved = false;
            for seed in 0..40 {
                let mut m = mob_with_seed(
                    types,
                    2,
                    "minecraft:enderman",
                    Vec3::new(0.5, 64.0, 0.5),
                    seed,
                );
                let start = m.position;
                let mut level = crate::health::TestLevel::new(0);
                push_entities(&mut m, &crammed_world, &mut level.level(), &mut Vec::new());
                assert_eq!(m.extra.counter2, 0, "cramming must settle counter2");
                if m.position != start {
                    cram_moved = true;
                    break;
                }
            }
            assert!(cram_moved, "cramming hurt must teleport enderman inline");

            let mut shulker_crammed = false;
            for seed in 0..40 {
                let mut s = mob_with_seed(
                    types,
                    3,
                    "minecraft:shulker",
                    Vec3::new(0.5, 64.0, 0.5),
                    seed,
                );
                s.health = 10.0;
                let mut level = crate::health::TestLevel::new(0);
                push_entities(&mut s, &crammed_world, &mut level.level(), &mut Vec::new());
                assert!(!s.extra.flag, "cramming must settle shulker teleport flag");
                if s.last_damage.is_some() {
                    shulker_crammed = true;
                    break;
                }
            }
            assert!(shulker_crammed, "shulker should be crammed for some seed");

            // 3. Block-walk hurts (cactus, campfire, sweet berry bush) settle inline.
            for (name, prev, pos) in [
                (
                    "cactus",
                    Vec3::new(4.5, 64.0, 0.5),
                    Vec3::new(4.5, 64.0, 0.5),
                ),
                (
                    "campfire",
                    Vec3::new(8.5, 64.0, 0.5),
                    Vec3::new(8.5, 64.0, 0.5),
                ),
                (
                    "sweet_berry_bush",
                    Vec3::new(12.2, 64.0, 0.5),
                    Vec3::new(12.5, 64.0, 0.5),
                ),
            ] {
                let mut moved = false;
                for seed in 0..40 {
                    let mut m = mob_with_seed(types, 4, "minecraft:enderman", pos, seed);
                    m.previous = prev;
                    let mut level = crate::health::TestLevel::new(0);
                    effects_from_blocks(&mut m, w, &mut level.level(), &mut Vec::new());
                    assert_eq!(m.extra.counter2, 0, "{name} must settle counter2");
                    if m.position != pos {
                        moved = true;
                        break;
                    }
                }
                assert!(moved, "{name} hurt must teleport enderman inline");
            }

            // 4. Queued EntityWrite::Hurt settles inline.
            let mut write_moved = false;
            for seed in 0..40 {
                let mut m = mob_with_seed(
                    types,
                    5,
                    "minecraft:enderman",
                    Vec3::new(0.5, 64.0, 0.5),
                    seed,
                );
                let start = m.position;
                let mut level = crate::health::TestLevel::new(0);
                apply_entity_write(
                    &mut m,
                    w,
                    &mut level.level(),
                    &mut Vec::new(),
                    mod_api::EntityWrite::Hurt {
                        source: None,
                        amount: 2.0,
                    },
                );
                assert_eq!(
                    m.extra.counter2, 0,
                    "EntityWrite::Hurt must settle counter2"
                );
                if m.position != start {
                    write_moved = true;
                    break;
                }
            }
            assert!(
                write_moved,
                "EntityWrite::Hurt must teleport enderman inline"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// The block walk sets `in_powder_snow` so a cactus teleport out of powder snow
/// still leaves the mob frozen for `freeze_tick`, and a move crossing powder snow
/// freezes a mob even when it ends on stone.
#[test]
#[ignore = "daily"]
fn walk_powder_snow_outlasts_a_cactus_teleport_and_freezes_across_a_move() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            floor_chunks(world, registry);
            let cactus = registry.default_state("minecraft:cactus").unwrap();
            let snow = registry.default_state("minecraft:powder_snow").unwrap();
            world.set(0, 64, 0, cactus).unwrap();
            world.set(1, 64, 0, snow).unwrap();
        },
        |w, types| {
            let mut teleported = false;
            for seed in 0..40 {
                let pos = Vec3::new(0.9, 64.0, 0.5);
                let mut m = mob_with_seed(types, 1, "minecraft:enderman", pos, seed);
                m.ticks_frozen = crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE;
                m.age = 40;
                let mut level = crate::health::TestLevel::new(0);
                walk_and_freeze(&mut m, w, &mut level.level(), &mut Vec::new());
                assert!(m.in_powder_snow, "walk must set in_powder_snow");
                assert_eq!(
                    m.ticks_frozen,
                    crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE,
                    "teleporting out of snow mid-walk must not thaw this tick"
                );
                if m.position != pos {
                    teleported = true;
                    break;
                }
            }
            assert!(
                teleported,
                "cactus hurt should teleport enderman for some seed"
            );

            let mut z = mob_with_seed(types, 2, "minecraft:zombie", Vec3::new(3.5, 64.0, 0.5), 0);
            z.previous = Vec3::new(0.5, 64.0, 0.5);
            let mut level = crate::health::TestLevel::new(0);
            walk_and_freeze(&mut z, w, &mut level.level(), &mut Vec::new());
            assert!(z.in_powder_snow, "crossing powder snow sets in_powder_snow");
            assert_eq!(z.ticks_frozen, 1, "crossing powder snow freezes by 1");
        },
    );
    assert!(ran, "vanilla data is missing");
}
