use super::*;
use std::sync::Arc;

fn check(water: bool, no_ai: bool, initial: i32, expected: [i32; 2]) {
    let ran = with_air_test_world(water, |w, types| {
        let kind = Arc::new(types.types["minecraft:axolotl"].clone());
        let mut mob = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
        mob.no_ai = no_ai;
        mob.no_gravity = true;
        mob.persistent = true;
        mob.attrs.speed = 0.0;
        mob.air = initial;
        let health = mob.health;
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        for (index, expected) in expected.into_iter().enumerate() {
            assert!(tick(&mut mob, w, &mut test_level.level(), &mut events));
            assert_eq!(mob.age, (index + 1) as u32);
            assert_eq!(mob.fluids.eye_in_water, water);
            assert_eq!(mob.health, health);
            assert_eq!(mob.no_ai, no_ai);
            assert_eq!(
                mob.air,
                expected,
                "water={water}, NoAI={no_ai}, initial={initial}, tick={}",
                index + 1
            );
        }
    });
    if !ran {
        eprintln!("Prepared mob data unavailable; Axolotl full-tick coverage did not run");
    }
}

/// NoAI skips `Axolotl.handleAirSupply`; `LivingEntity.baseTick`
/// refills only below the maximum, so loaded air above 6000 is kept
/// on the first tick instead of being clamped down to it.
#[test]
#[ignore = "daily"]
fn noai_axolotl_keeps_air_above_its_maximum() {
    for water in [false, true] {
        check(water, true, 6001, [6001, 6001]);
        check(water, true, 7000, [7000, 7000]);
    }
}

/// Alive and below the maximum, a NoAI axolotl still refills by
/// four a tick, never past 6000.
#[test]
#[ignore = "daily"]
fn noai_axolotl_refills_by_four_up_to_its_maximum() {
    for water in [false, true] {
        check(water, true, 6000, [6000, 6000]);
        check(water, true, 5999, [6000, 6000]);
        check(water, true, 100, [104, 108]);
    }
}

/// With AI, handleAirSupply still uses the pre-super air on land and
/// writes the axolotl maximum in water. The NoAI exception must not
/// alter that policy.
#[test]
#[ignore = "daily"]
fn normal_axolotl_keeps_its_custom_handler() {
    check(false, false, 6000, [5999, 5998]);
    check(false, false, 100, [99, 98]);
    check(true, false, 6000, [6000, 6000]);
    check(true, false, 100, [6000, 6000]);
}

fn check_dead(water: bool, no_ai: bool, initial: i32) {
    if !check_dead_air("minecraft:axolotl", water, no_ai, initial) {
        eprintln!("Prepared mob data unavailable; dead Axolotl coverage did not run");
    }
}

/// NoAI only: `Axolotl.baseTick` skips `handleAirSupply` without
/// AI (with AI, its else branch resets a dead axolotl to 6000), and
/// `LivingEntity.baseTick`'s refill is alive-only, so a dead NoAI
/// axolotl keeps whatever air it died with.
#[test]
#[ignore = "daily"]
fn dead_axolotl_does_not_refill_air() {
    for water in [false, true] {
        check_dead(water, true, 100);
        check_dead(water, true, 6001);
    }
}
