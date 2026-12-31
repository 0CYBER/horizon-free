use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn allays_heal_on_tenth_ticks_without_enabling_noai_work() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        for no_ai in [true, false] {
            for initial in [10.0_f32, 19.5, 20.0] {
                let kind = Arc::new(types.types["minecraft:allay"].clone());
                let mut mob = Mob::new(1, kind, Vec3::new(16.5, 101.0, 16.5), 0.0);
                mob.no_ai = no_ai;
                mob.no_gravity = true;
                mob.persistent = true;
                mob.health = initial;
                mob.extra.ints[2] = 37;
                mob.extra.allay.get_or_insert_default();
                super::super::allay::set_pickup_cooldown(&mut mob, Some(41));
                mob.extra.egg_time = 30;
                assert_eq!(mob.attrs.max_health, 20.0);
                assert_eq!(mob.age, 0);
                let mut test_level = crate::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                for elapsed in 1..=20 {
                    assert!(tick(&mut mob, w, &mut level, &mut events));
                    assert_eq!(mob.age, elapsed);
                    assert_eq!(
                        mob.health,
                        (initial + (elapsed / 10) as f32).min(20.0),
                        "NoAI={no_ai}, initial={initial}, tick={elapsed}"
                    );
                    assert_eq!(mob.extra.egg_time, 30 - elapsed as i32);
                    let skipped = if no_ai { 0 } else { elapsed as i32 };
                    assert_eq!(mob.extra.ints[2], 37 - skipped);
                    assert_eq!(
                        super::super::allay::pickup_cooldown(&mob),
                        Some(41 - skipped)
                    );
                }
            }
        }
    });
    if !ran {
        eprintln!("Prepared mob data unavailable; Allay tick coverage did not run");
    }
}
