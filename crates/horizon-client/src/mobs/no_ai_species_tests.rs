//! `Bee.aiStep`, `Guardian.aiStep`, `WanderingTrader.aiStep` and
//! `Camel.aiStep` run after their super step with or without AI (`NoAI`
//! skips only `serverAiStep`/`customServerAiStep` and travel): each test
//! ticks a NoAI mob of one species and checks its own step's effect.
use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn a_no_ai_bee_runs_down_its_stay_out_of_hive_countdown() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:bee"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(8.5, 300.0, 8.5), 0.0);
            m.no_ai = true;
            m.persistent = true;
            crate::mobs::bee::set_stay_out_of_hive_countdown(&mut m);
            let mut test_level = crate::health::TestLevel::new(2);
            assert!(tick(&mut m, w, &mut test_level.level(), &mut Vec::new()));
            assert_eq!(
                crate::mobs::bee::get(&m).map(|b| b.stay_out_of_hive),
                Some(399),
                "Bee.aiStep decrements the countdown without AI"
            );
        },
    );
    assert!(ran, "the prepared resources were not found");
}

#[test]
#[ignore = "daily"]
fn a_no_ai_wandering_trader_is_discarded_when_its_despawn_delay_runs_out() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(8.5, 300.0, 8.5), 0.0);
            m.no_ai = true;
            m.persistent = true;
            m.extra.ints[5] = 1;
            let mut test_level = crate::health::TestLevel::new(2);
            tick(&mut m, w, &mut test_level.level(), &mut Vec::new());
            assert_eq!(m.extra.ints[5], 0, "the despawn delay counted down");
            assert!(m.removed, "WanderingTrader.aiStep discarded it without AI");
        },
    );
    assert!(ran, "the prepared resources were not found");
}

#[test]
#[ignore = "daily"]
fn a_no_ai_camel_runs_down_its_dash_clock() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:camel"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(8.5, 300.0, 8.5), 0.0);
            m.no_ai = true;
            m.persistent = true;
            m.extra.anim_ticks = 1;
            let mut test_level = crate::health::TestLevel::new(2);
            assert!(tick(&mut m, w, &mut test_level.level(), &mut Vec::new()));
            assert_eq!(
                m.extra.anim_ticks, 0,
                "Camel.aiStep ran the dash clock down without AI"
            );
        },
    );
    assert!(ran, "the prepared resources were not found");
}

#[test]
#[ignore = "daily"]
fn a_no_ai_guardian_flops_on_land() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:guardian"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(8.5, 300.0, 8.5), 0.0);
            m.no_ai = true;
            m.persistent = true;
            m.on_ground = true;
            let mut test_level = crate::health::TestLevel::new(2);
            let mut events = Vec::new();
            assert!(tick(&mut m, w, &mut test_level.level(), &mut events));
            assert!(
                !m.on_ground,
                "Guardian.aiStep's flop lifted it off the land"
            );
            assert!(
                (m.velocity.y - 0.5).abs() < 1.0e-9,
                "the flop's upward push: {}",
                m.velocity.y
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, crate::mobs::MobEvent::Sound("entity.guardian.flop", ..))),
                "the flop is heard without AI"
            );
        },
    );
    assert!(ran, "the prepared resources were not found");
}

#[test]
#[ignore = "daily"]
fn a_fish_on_land_flops_and_moves_upward_in_the_same_tick() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            for (kind_id, flop_sound) in [
                ("minecraft:cod", "entity.cod.flop"),
                ("minecraft:tadpole", "entity.tadpole.flop"),
            ] {
                let kind = Arc::new(types.types[kind_id].clone());
                let start = Vec3::new(8.5, 300.0, 8.5);
                let mut m = Mob::new(1, kind, start, 0.0);
                m.persistent = true;
                m.fluids.in_water = false;
                m.on_ground = true;
                m.vertical_collision_below = true;
                let mut test_level = crate::health::TestLevel::new(2);
                let mut events = Vec::new();
                assert!(tick(&mut m, w, &mut test_level.level(), &mut events));
                assert!(!m.on_ground, "{kind_id} lifted off the ground");
                assert_eq!(
                    m.position.y,
                    start.y + f64::from(0.4_f32),
                    "{kind_id} moved upward in the same tick with float-widened 0.4F"
                );
                assert!(
                    events.iter().any(
                        |e| matches!(e, crate::mobs::MobEvent::Sound(s, ..) if *s == flop_sound)
                    ),
                    "{kind_id} played {flop_sound}"
                );
            }
        },
    );
    assert!(ran, "the prepared resources were not found");
}

#[test]
#[ignore = "daily"]
fn a_no_ai_fish_flops_on_land() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            for (kind_id, flop_sound) in [
                ("minecraft:cod", "entity.cod.flop"),
                ("minecraft:tadpole", "entity.tadpole.flop"),
            ] {
                let kind = Arc::new(types.types[kind_id].clone());
                let start = Vec3::new(8.5, 300.0, 8.5);
                let mut m = Mob::new(1, kind, start, 0.0);
                m.no_ai = true;
                m.persistent = true;
                m.fluids.in_water = false;
                m.on_ground = true;
                m.vertical_collision_below = true;
                let mut test_level = crate::health::TestLevel::new(2);
                let mut events = Vec::new();
                assert!(tick(&mut m, w, &mut test_level.level(), &mut events));
                assert!(!m.on_ground, "NoAI {kind_id} left the ground on flop");
                assert!(m.needs_sync, "NoAI {kind_id} marked needs_sync");
                assert_eq!(
                    m.velocity.y,
                    f64::from(0.4_f32),
                    "NoAI {kind_id} applied float-widened 0.4F hop"
                );
                assert_eq!(m.position, start, "NoAI {kind_id} did not travel");
                assert!(
                    events.iter().any(
                        |e| matches!(e, crate::mobs::MobEvent::Sound(s, ..) if *s == flop_sound)
                    ),
                    "NoAI {kind_id} played {flop_sound}"
                );
            }
        },
    );
    assert!(ran, "the prepared resources were not found");
}
