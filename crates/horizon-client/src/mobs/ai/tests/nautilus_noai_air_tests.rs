use super::*;
use std::sync::Arc;

fn check(water: bool, no_ai: bool, initial: i32, expected: [i32; 2]) {
    let ran = with_air_test_world(water, |w, types| {
        let kind = Arc::new(types.types["minecraft:nautilus"].clone());
        assert!(kind.flags.needs_water && kind.flags.breathes_water);
        let mut mob = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
        mob.no_ai = no_ai;
        mob.no_gravity = true;
        mob.persistent = true;
        mob.attrs.speed = 0.0;
        mob.health = 10.0;
        mob.air = initial;
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        for (index, expected) in expected.into_iter().enumerate() {
            assert!(tick(&mut mob, w, &mut test_level.level(), &mut events));
            assert_eq!(mob.age, (index + 1) as u32);
            assert_eq!(mob.fluids.eye_in_water, water);
            assert_eq!(mob.health, 10.0);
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
        eprintln!("Prepared mob data unavailable; Nautilus full-tick coverage did not run");
    }
}

/// `Nautilus.baseTick`: NoAI skips only handleAirSupply; super.baseTick
/// still refills a breathing mob by four, capped at 300. Air loaded
/// above 300 is not refilled at all in vanilla
/// (`getAirSupply() < getMaxAirSupply()`), so it is kept, not clamped.
#[test]
#[ignore = "daily"]
fn noai_nautilus_keeps_superclass_refill_in_both_media() {
    for water in [false, true] {
        check(water, true, 300, [300, 300]);
        check(water, true, 299, [300, 300]);
        check(water, true, 100, [104, 108]);
        check(water, true, 301, [301, 301]);
    }
}

fn check_dead(water: bool, no_ai: bool, initial: i32) {
    if !check_dead_air("minecraft:nautilus", water, no_ai, initial) {
        eprintln!("Prepared mob data unavailable; dead Nautilus coverage did not run");
    }
}

/// NoAI only: `Nautilus.baseTick` skips `handleAirSupply` without
/// AI (with AI, its else branch resets a dead nautilus to 300), and
/// `LivingEntity.baseTick`'s refill is alive-only, so a dead NoAI
/// nautilus keeps whatever air it died with.
#[test]
#[ignore = "daily"]
fn dead_nautilus_does_not_refill_air() {
    for water in [false, true] {
        check_dead(water, true, 100);
        check_dead(water, true, 301);
    }
}

/// With AI, handleAirSupply still uses the pre-super air on land and
/// writes300 in water. The NoAI exception must not alter that policy.
#[test]
#[ignore = "daily"]
fn normal_nautilus_keeps_its_custom_handler() {
    check(false, false, 300, [299, 298]);
    check(false, false, 100, [99, 98]);
    check(true, false, 300, [300, 300]);
    check(true, false, 100, [300, 300]);
}
