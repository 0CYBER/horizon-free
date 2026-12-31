use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn ravager_counters_tick_without_ai_and_stun_starts_a_full_roar() {
    crate::mobs::world::with_test_world(&[], |w, types| {
        for no_ai in [false, true] {
            for initial in [(20, 30, 5), (0, 0, 0), (-2, -3, -4), (2, 2, 0)] {
                let kind = Arc::new(types.types["minecraft:ravager"].clone());
                let mut mob = Mob::new(1, kind, Vec3::new(10.5, 200.0, 10.5), 0.0);
                mob.no_ai = no_ai;
                mob.no_gravity = true;
                mob.persistent = true;
                mob.extra.counter = initial.0;
                mob.extra.counter2 = initial.1;
                mob.extra.anim_ticks = initial.2;
                let mut test_level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                for elapsed in 1..=22 {
                    tick(&mut mob, w, &mut test_level.level(), &mut events);
                    let attack = if initial.0 > 0 {
                        (initial.0 - elapsed).max(0)
                    } else {
                        initial.0
                    };
                    let stun = if initial.1 > 0 {
                        (initial.1 - elapsed).max(0)
                    } else {
                        initial.1
                    };
                    let roar = match initial {
                        (20, 30, 5) => (5 - elapsed).max(0),
                        (2, 2, 0) if elapsed >= 2 => (22 - elapsed).max(0),
                        _ => initial.2,
                    };
                    assert_eq!(
                        (mob.extra.counter, mob.extra.counter2, mob.extra.anim_ticks),
                        (attack, stun, roar),
                        "NoAI={no_ai}, initial={initial:?}, tick={elapsed}"
                    );
                }
            }
        }
    });
}
