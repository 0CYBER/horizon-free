use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn eligible_trader_llama_delay_advances_in_actual_no_ai_tick() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let mut differences = Vec::new();
    let ran = crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:trader_llama"].clone());
            let fresh = || {
                let mut mob = Mob::new(1, kind.clone(), Vec3::new(4.5, 200.0, 4.5), 0.0);
                mob.no_ai = true;
                mob.no_gravity = true;
                mob.silent = true;
                mob.extra.ints[0] = 5;
                mob
            };
            // Existing eligibility stays in the shared helper. These are focused
            // model controls, not runtime claims about real leash/rider sessions.
            let mut trader = Mob::new(
                50,
                Arc::new(types.types["minecraft:wandering_trader"].clone()),
                Vec3::new(30.5, 200.0, 30.5),
                0.0,
            );
            trader.extra.ints[5] = 13;
            let cow = Mob::new(
                51,
                Arc::new(types.types["minecraft:cow"].clone()),
                Vec3::new(40.5, 200.0, 40.5),
                0.0,
            );
            let seen = [
                trader.seen(None, &crate::items::Items::empty()),
                cow.seen(None, &crate::items::Items::empty()),
            ];
            assert_eq!(seen[0].delay, 13);
            let view = MobWorld {
                others: &seen,
                ..w.clone()
            };
            for guard in [
                "tame",
                "persistent",
                "age-lock",
                "rider",
                "other-mob-leash",
                "player-leash",
            ] {
                let mut mob = fresh();
                match guard {
                    "tame" => mob.extra.tame = true,
                    "persistent" => mob.persistent = true,
                    "age-lock" => mob.extra.age_locked = true,
                    "rider" => mob.rider = Some(super::super::equine::Rider::default()),
                    "other-mob-leash" => {
                        mob.extra.leash = Some(super::super::leash::Holder::Mob(51))
                    }
                    "player-leash" => mob.extra.leash = Some(super::super::leash::Holder::Player),
                    _ => unreachable!(),
                }
                super::super::caravan::trader_llama_tick(&mut mob, &view);
                assert_eq!(mob.extra.ints[0], 5, "{guard}");
                assert!(!mob.removed, "{guard}");
            }
            let mut linked = fresh();
            linked.extra.leash = Some(super::super::leash::Holder::Mob(50));
            super::super::caravan::trader_llama_tick(&mut linked, &view);
            assert_eq!(linked.extra.ints[0], 12, "trader delay minus one");

            for initial in [0, 5, 47999] {
                let mut mob = fresh();
                mob.extra.ints[0] = initial;
                mob.health = mob.attrs.max_health - 2.0;
                let health = mob.health;
                let steps = if initial == 0 { 1 } else { 5 };
                for elapsed in 1..=steps {
                    let mut expected_random = mob.random.clone();
                    expected_random.next_int_bound(1000).unwrap(); // Existing Mob.baseTick ambient draw only.
                    let mut test_level = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    tick(&mut mob, w, &mut test_level.level(), &mut events);
                    assert_eq!(mob.age, elapsed as u32, "actual tick reached");
                    assert_eq!(
                        mob.health, health,
                        "NoAI must not run unrelated llama healing"
                    );
                    assert_eq!(
                        mob.random.state(),
                        expected_random.state(),
                        "NoAI must not add the healing draw"
                    );
                    let expected = initial - elapsed;
                    if mob.extra.ints[0] != expected || mob.removed != (expected <= 0) {
                        differences.push((
                            initial,
                            elapsed,
                            expected,
                            mob.extra.ints[0],
                            mob.removed,
                        ));
                    }
                }
            }
            // The normal-AI caller already reaches the same timer.
            let mut normal = fresh();
            normal.no_ai = false;
            normal.health = normal.attrs.max_health;
            let mut events = Vec::new();
            tick(
                &mut normal,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
            assert_eq!(normal.extra.ints[0], 4);
        },
    );
    assert!(
        ran,
        "prepared resources must actually admit the mob tick world"
    );
    assert!(
        differences.is_empty(),
        "NoAI trader timer mismatch: {differences:?}"
    );
}
