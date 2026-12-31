use super::*;
use horizon_world::registry::BlockRegistry;
use std::sync::Arc;

fn golem(types: &crate::mobs::MobTypes) -> Mob {
    let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    register(&mut m);
    m
}

fn zombie(types: &crate::mobs::MobTypes) -> Mob {
    let kind = Arc::new(types.types["minecraft:zombie"].clone());
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    register(&mut m);
    m.no_ai = true;
    m.random = horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(3));
    m
}

/// `Mob.isSunBurnTick`: `isInWaterOrRain() || isInPowderSnow || wasInPowderSnow`
/// is not burnable, so a zombie standing in powder snow does not burn. The
/// draws are the mob's own, so the answer over a run of them is fixed.
#[test]
#[ignore = "daily"]
fn powder_snow_keeps_a_zombie_from_burning_in_daylight() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        build_with("minecraft:powder_snow"),
        |w, types| {
            let mut day = w.clone();
            day.monsters_burn = true;
            let mut m = zombie(types);
            let burns = |m: &mut Mob| (0..500).any(|_| sun_burn_tick(m, &day));
            assert!(!burns(&mut m), "in the powder snow at (0, 64, 0)");
            // The same mob out of it, in plain daylight: the same draws burn it.
            m.position = Vec3::new(3.5, 64.0, 3.5);
            assert!(!m.was_in_powder_snow);
            assert!(burns(&mut m), "in plain daylight");
            // Having been in the powder snow last tick (`wasInPowderSnow`).
            m.was_in_powder_snow = true;
            assert!(!burns(&mut m), "was in the powder snow");
            // It waits that one tick before the sun reaches it.
            m.was_in_powder_snow = false;
            assert!(burns(&mut m), "the tick after it stepped out");
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// NaN brightness (an `ambient_light` that overflows to infinity at light
/// level 15, where the curve is 1) rejects in `isSunBurnTick` without
/// consuming the draw, as the `br > 0.5 && ...` form did: `br <= 0.5`
/// would let NaN through to the draw and the ignition.
#[test]
#[ignore = "daily"]
fn nan_brightness_keeps_a_zombie_from_burning_without_a_draw() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        build_with("minecraft:powder_snow"),
        |w, types| {
            let mut dt = (*w.dimension_type).clone();
            dt.ambient_light = f32::INFINITY;
            let mut day = w.clone();
            day.monsters_burn = true;
            day.dimension_type = &dt;
            let mut m = zombie(types);
            m.position = Vec3::new(3.5, 64.0, 3.5);
            let eye = (
                m.position.x.floor_i32(),
                m.eye_y().floor_i32(),
                m.position.z.floor_i32(),
            );
            assert!(day.brightness(eye.0, eye.1, eye.2).is_nan());
            assert!(!sun_burn_tick(&mut m, &day));
            let mut untouched = zombie(types);
            assert_eq!(
                m.random.next_float(),
                untouched.random.next_float(),
                "no draw consumed"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `PowderSnowBlock.entityInside`: a mob that is already burning destroys
/// the powder snow (`mobGriefing`) and is put out, once, and then no longer
/// catches fire there in daylight.
#[test]
#[ignore = "daily"]
fn a_burning_zombie_in_powder_snow_breaks_the_block_and_is_put_out() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        build_with("minecraft:powder_snow"),
        |w, types| {
            let mut day = w.clone();
            day.monsters_burn = true;
            let mut m = zombie(types);
            m.ignite_for_ticks(100);
            assert!(m.is_on_fire());
            let (mut lr, mut events) = (crate::health::TestLevel::new(7), Vec::new());
            assert!(tick(&mut m, &day, &mut lr.level(), &mut events));
            let broken: Vec<([i32; 3], bool)> = events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::BreakBlock { pos, drop, .. } => Some((*pos, *drop)),
                    _ => None,
                })
                .collect();
            assert_eq!(broken, vec![([0, 64, 0], false)], "the powder snow breaks");
            assert_eq!(m.fire_ticks, 0, "and puts the zombie out");
            events.clear();
            for _ in 0..200 {
                tick(&mut m, &day, &mut lr.level(), &mut events);
            }
            assert!(!m.removed, "the zombie stays");
            assert_eq!(m.fire_ticks, 0, "no sun burn while it stands in it");
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, MobEvent::BreakBlock { .. })),
                "nothing left to destroy"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `LayeredCauldronBlock.entityInside`: a burning mob takes one level out of the cauldron
/// that puts it out, without `mob_griefing` too (`Entity.mayInteract`). Every powder snow
/// block it touches in one step melts (`StepBasedCollector`).
#[test]
#[ignore = "daily"]
fn a_burning_zombie_lowers_a_cauldron_and_melts_all_the_snow_it_touches() {
    for (block, griefing, x) in [
        ("minecraft:water_cauldron", false, 0.5),
        ("minecraft:powder_snow", true, 1.0),
    ] {
        let build = move |world: &mut crate::world::World,
                          registry: &horizon_world::registry::BlockRegistry| {
            build_with(block)(world, registry);
            let state = registry.default_state(block).unwrap();
            world.set(1, 64, 0, state).unwrap();
        };
        let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
            let mut w = w.clone();
            w.mob_griefing = griefing;
            let mut m = zombie(types);
            m.position.x = x;
            m.previous = m.position;
            m.ignite_for_ticks(100);
            let (mut lr, mut events) = (crate::health::TestLevel::new(7), Vec::new());
            effects_from_blocks(&mut m, &w, &mut lr.level(), &mut events);
            effects_from_blocks(&mut m, &w, &mut lr.level(), &mut events);
            let changed: Vec<_> = (events.iter())
                .filter_map(|e| match e {
                    MobEvent::LowerCauldron { pos } => Some(("lower", *pos)),
                    MobEvent::BreakBlock { pos, .. } => Some(("melt", *pos)),
                    _ => None,
                })
                .collect();
            if griefing {
                assert_eq!(changed, [("melt", [0, 64, 0]), ("melt", [1, 64, 0])]);
            } else {
                assert_eq!(changed, [("lower", [0, 64, 0])]);
            }
            assert_eq!(m.fire_ticks, 0);
        });
        assert!(ran, "vanilla data is missing");
    }
}

/// `WitherRoseBlock.entityInside` tests the world difficulty and
/// `isInvulnerableTo(wither)`, not the regional difficulty of a fresh
/// chunk and not the hit timer: a golem that was just hurt still gets it.
#[test]
#[ignore = "daily"]
fn wither_rose_applies_wither_whatever_the_hit_timer_and_local_difficulty() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        build_with("minecraft:wither_rose"),
        |w, types| {
            let mut m = golem(types);
            m.invulnerable = 15;
            assert_eq!(w.difficulty.base, 2);
            flower_contact_effects(&mut m, w);
            assert!(m.has_effect("minecraft:wither"), "normal difficulty");

            let mut peaceful = w.clone();
            peaceful.difficulty = crate::mobs::spawning::LocalDifficulty::new(0, 18000, 0, 0.0);
            let mut m = golem(types);
            flower_contact_effects(&mut m, &peaceful);
            assert!(!m.has_effect("minecraft:wither"), "peaceful");
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `Entity.checkInsideBlocks` runs `WitherRoseBlock.entityInside` for every
/// block the box sweeps between the tick's start and end: a zombie falling
/// three blocks in one tick (about terminal speed) passes through the
/// rose's cell between the two boxes and gets wither, while one standing
/// beside it does not.
#[test]
#[ignore = "daily"]
fn a_mob_falling_past_a_wither_rose_gets_wither_and_one_beside_it_does_not() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        build_with("minecraft:wither_rose"),
        |w, types| {
            // Boxes 65..67 and 62..64: the rose's cell 64 is between them.
            let mut falling = zombie(types);
            falling.previous = Vec3::new(0.5, 65.0, 0.5);
            falling.position = Vec3::new(0.5, 62.0, 0.5);
            flower_contact_effects(&mut falling, w);
            assert!(
                falling.has_effect("minecraft:wither"),
                "inside the rose on the way past it"
            );

            let mut beside = zombie(types);
            beside.previous = Vec3::new(3.5, 64.0, 0.5);
            beside.position = Vec3::new(3.5, 64.0, 0.5);
            flower_contact_effects(&mut beside, w);
            assert!(!beside.has_effect("minecraft:wither"), "beside it");
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// `applyEffectsFromBlocks` runs after `baseTick` counted the fire and
/// the invulnerable time down: standing in lava a golem reads Fire 300
/// (not 299) after its first tick, and the hit that tick starts has its
/// full invulnerable time.
#[test]
#[ignore = "daily"]
fn lava_ignites_to_the_full_time_and_hits_after_the_timers_count_down() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran =
        crate::mobs::world::with_built_test_world(&[], build_with("minecraft:lava"), |w, types| {
            let mut m = golem(types);
            let mut events = Vec::new();
            let start = m.health;
            base_tick(&mut m, w, level, &mut events);
            assert_eq!(m.health, start - 4.0, "one lava hit");
            assert_eq!(m.fire_ticks, 300, "fire after the first tick");
            assert_eq!(m.invulnerable, 20, "the hit's own invulnerable time");
            for _ in 0..10 {
                base_tick(&mut m, w, level, &mut events);
            }
            assert_eq!(m.health, start - 8.0, "second hit on tick 11");
            assert_eq!(m.fire_ticks, 300);
        });
    assert!(ran, "the vanilla test resources must be available");
}

/// `Entity.baseTick`: `isInLava()` is false while `firstTick` holds, so a
/// mob loaded burning (Fire a multiple of 20) into lava takes the 1-point
/// on-fire hit on its first tick; the lava contact after it then lands
/// only the excess over that hit (4 - 1) inside the hurt cooldown. From
/// the second tick the periodic hit is suppressed in lava again.
#[test]
#[ignore = "daily"]
fn a_burning_mob_loaded_into_lava_takes_on_fire_damage_on_its_first_tick() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran =
        crate::mobs::world::with_built_test_world(&[], build_with("minecraft:lava"), |w, types| {
            let mut m = golem(types);
            assert!(m.first_tick);
            m.fire_ticks = 20;
            let mut events = Vec::new();
            let start = m.health;
            base_tick(&mut m, w, level, &mut events);
            let hits: Vec<(DamageKind, f32)> = m
                .combat
                .entries
                .iter()
                .map(|entry| (entry.source.kind, entry.damage))
                .collect();
            assert_eq!(
                hits,
                [(DamageKind::OnFire, 1.0), (DamageKind::Lava, 3.0)],
                "tick 1: on-fire hit, then lava's excess"
            );
            assert_eq!(
                m.health,
                start - 4.0,
                "one plus the excess is the lava hit's 4"
            );
            assert_eq!(
                m.fire_ticks, 300,
                "lava contact re-ignites to the full time"
            );
            assert!(!m.first_tick);
            // Second tick: in lava for good now, so no periodic hit, and
            // the lava hit is refused inside the first tick's cooldown.
            base_tick(&mut m, w, level, &mut events);
            assert_eq!(m.combat.entries.len(), 2, "no new hit on tick 2");
            assert_eq!(m.health, start - 4.0);
        });
    assert!(ran, "the vanilla test resources must be available");
}

/// A mob killed by a fire block's hit starts counting its death on the
/// next tick, and the fire it lies in does not light it again: its Fire
/// runs down from 160.
#[test]
#[ignore = "daily"]
fn a_mob_killed_in_fire_counts_its_death_from_the_next_tick_and_burns_down() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran =
        crate::mobs::world::with_built_test_world(&[], build_with("minecraft:fire"), |w, types| {
            let mut m = golem(types);
            m.health = 1.0;
            let mut events = Vec::new();
            base_tick(&mut m, w, level, &mut events);
            assert!(!m.alive(), "the fire's hit kills it");
            assert_eq!(m.fire_ticks, 160, "lit to the full time by the hit");
            assert_eq!(m.death_time, 0, "killed after the death count");
            for tick in 1..=3 {
                base_tick(&mut m, w, level, &mut events);
                assert_eq!(m.death_time, tick);
                assert_eq!(m.fire_ticks, 160 - tick, "not lit again while dead");
            }
        });
    assert!(ran, "the vanilla test resources must be available");
}

/// `LavaCauldronBlock.entityInside` ignites and hurts a mob standing in a
/// lava cauldron as lava does (#13100: a chicken farm's cauldron), through
/// the inside-block sweep `applyEffectsFromBlocks` runs after the move.
#[test]
#[ignore = "daily"]
fn a_lava_cauldron_burns_the_mob_inside_it() {
    let build = build_with("minecraft:lava_cauldron");
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let mut m = golem(types);
        m.previous = m.position;
        let mut events = Vec::new();
        let start = m.health;
        effects_from_blocks(&mut m, w, level, &mut events);
        assert_eq!(m.health, start - 4.0, "one lava hit");
        assert_eq!(m.fire_ticks, 300, "ignited to the full time");
    });
    assert!(ran, "the vanilla test resources must be available");
}

/// `LavaCauldronBlock.entityInside` on the move itself (#21770): a
/// chicken that falls into the cauldron this tick is ignited and hurt
/// by the inside walk, while one standing on top of it is not.
#[test]
#[ignore = "daily"]
fn a_chicken_falling_into_a_lava_cauldron_burns() {
    let build = build_with("minecraft:lava_cauldron");
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let chicken = |at: Vec3| {
            let kind = Arc::new(types.types["minecraft:chicken"].clone());
            let mut m = Mob::new(1, kind, at, 0.0);
            register(&mut m);
            m
        };
        // Falling in: the tick's move ends standing in the lava.
        let mut falling = chicken(Vec3::new(0.5, 66.0, 0.5));
        falling.position = Vec3::new(0.5, 64.25, 0.5);
        let mut events = Vec::new();
        let start = falling.health;
        effects_from_blocks(&mut falling, w, level, &mut events);
        assert_eq!(falling.health, start - 4.0, "one lava hit on landing in");
        assert_eq!(falling.fire_ticks, 300, "ignited to the full time");
        // Starting in the gap above the lava must not count as a hit
        // or mask the contact when the chicken moves down.
        let mut at_rim = chicken(Vec3::new(0.5, 64.97, 0.5));
        effects_from_blocks(&mut at_rim, w, level, &mut events);
        assert_eq!(at_rim.health, start);
        assert_eq!(at_rim.fire_ticks, 0);
        at_rim.position = Vec3::new(0.5, 64.25, 0.5);
        effects_from_blocks(&mut at_rim, w, level, &mut events);
        assert_eq!(at_rim.health, start - 4.0);
        assert_eq!(at_rim.fire_ticks, 300);

        // Standing on top is outside the filled shape.
        let mut on_top = chicken(Vec3::new(0.5, 65.0, 0.5));
        let top_start = on_top.health;
        let mut events = Vec::new();
        effects_from_blocks(&mut on_top, w, level, &mut events);
        assert_eq!(on_top.health, top_start, "unhurt on top");
        assert_eq!(on_top.fire_ticks, 0, "not ignited on top");
    });
    assert!(ran, "the vanilla test resources must be available");
}

/// A dead mob is not walked (`Entity.checkInsideBlocks` stops when
/// `!isAlive()`): a corpse in a lava cauldron is neither hurt nor
/// re-ignited while its death ticks run down.
#[test]
#[ignore = "daily"]
fn a_dead_mob_in_a_lava_cauldron_is_not_reignited() {
    let build = build_with("minecraft:lava_cauldron");
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let mut m = golem(types);
        m.previous = m.position;
        m.health = 0.0;
        m.fire_ticks = 7;
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        effects_from_blocks(&mut m, w, &mut test_level.level(), &mut events);
        assert_eq!(m.health, 0.0, "no lava hit on a dead mob");
        assert_eq!(m.fire_ticks, 7, "not re-ignited");
    });
    assert!(ran, "the vanilla test resources must be available");
}

/// Two cauldrons in a row on the stone floor: `first` at x=2, `second` at
/// x=4, both at y=64.
fn build_two_cauldrons(
    first: &'static str,
    second: &'static str,
) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
    move |world, registry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -1..1 {
            for cz in -1..1 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -4..8 {
            for z in -4..4 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        world
            .set(2, 64, 0, registry.default_state(first).unwrap())
            .unwrap();
        world
            .set(4, 64, 0, registry.default_state(second).unwrap())
            .unwrap();
    }
}

/// `Entity.checkInsideBlocks` sweeps the move: a zombie crossing a lava
/// cauldron between its start and end boxes (neither box inside the
/// cauldron at (0, 64, 0)) is ignited and hurt, as `LavaCauldronBlock`
/// 's filled shape is swept along the move.
#[test]
#[ignore = "daily"]
fn a_mob_crossing_a_lava_cauldron_between_its_endpoints_burns() {
    let build = build_with("minecraft:lava_cauldron");
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let mut m = zombie(types);
        m.previous = Vec3::new(-2.5, 64.0, 0.5);
        m.position = Vec3::new(2.5, 64.0, 0.5);
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let start = m.health;
        effects_from_blocks(&mut m, w, &mut test_level.level(), &mut events);
        assert!(m.health < start, "the lava hit landed on the way past");
        assert_eq!(m.invulnerable, 20, "the hit's own invulnerable time");
        assert_eq!(m.fire_ticks, 300, "ignited to the full time");
    });
    assert!(ran, "the vanilla test resources must be available");
}

/// The cauldrons' effects land in step order along the move: crossing a
/// lava cauldron then a water cauldron ignites, hurts, and is put out;
/// crossing them the other way round ends burning.
#[test]
#[ignore = "daily"]
fn lava_and_water_cauldrons_apply_in_the_order_crossed() {
    for (first, second, burning) in [
        ("minecraft:lava_cauldron", "minecraft:water_cauldron", false),
        ("minecraft:water_cauldron", "minecraft:lava_cauldron", true),
    ] {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            build_two_cauldrons(first, second),
            |w, types| {
                let mut m = zombie(types);
                m.previous = Vec3::new(0.5, 64.0, 0.5);
                m.position = Vec3::new(5.5, 64.0, 0.5);
                let mut test_level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let start = m.health;
                effects_from_blocks(&mut m, w, &mut test_level.level(), &mut events);
                assert!(m.health < start, "the lava hit landed either way round");
                assert_eq!(m.invulnerable, 20, "the hit's own invulnerable time");
                assert_eq!(
                    m.fire_ticks > 0,
                    burning,
                    "burning after {first} then {second}"
                );
                if burning {
                    assert_eq!(m.fire_ticks, 300, "ignited last, to the full time");
                }
            },
        );
        assert!(ran, "the vanilla test resources must be available");
    }
}

/// Above the lava content (15/16) and clear of the walls, the filled
/// shape is not swept: a zombie hovering with its feet at 64.97 over the
/// cauldron at (0, 64, 0) does not burn.
#[test]
#[ignore = "daily"]
fn a_mob_above_a_lava_cauldrons_content_does_not_burn() {
    let build = build_with("minecraft:lava_cauldron");
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let mut m = zombie(types);
        m.previous = Vec3::new(0.5, 64.97, 0.5);
        m.position = Vec3::new(0.5, 64.97, 0.5);
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let start = m.health;
        effects_from_blocks(&mut m, w, &mut test_level.level(), &mut events);
        assert_eq!(m.health, start, "no lava hit above the content");
        assert_eq!(m.fire_ticks, 0, "not ignited");
    });
    assert!(ran, "the vanilla test resources must be available");
}
