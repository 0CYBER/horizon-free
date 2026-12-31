use super::*;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn sleep_answer_is_applied_with_or_without_ai() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        for no_ai in [false, true] {
            for may_continue in [false, true] {
                let kind = Arc::new(types.types["minecraft:villager"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(4.0, 220.0, 4.0), 0.0);
                m.no_ai = no_ai;
                m.no_gravity = true;
                m.persistent = true;
                m.extra.ints[1] = 1;
                let ext = super::super::villager::ext_mut(&mut m);
                ext.sleeping_pos = Some([4, 220, 4]);
                ext.may_continue_sleeping = Some(may_continue);
                tick(
                    &mut m,
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    &mut Vec::new(),
                );
                assert_eq!(
                    super::super::villager::sleeping(&m),
                    may_continue,
                    "NoAI={no_ai}"
                );
            }
        }
    });
    if !ran {
        eprintln!("sleep regression needs prepared vanilla resources");
    }
}

/// Official Java 26.3: NoAI leaves both age clocks running. AgeLocked
/// holds a baby's age, but a positive breeding cooldown still expires.
#[test]
#[ignore = "daily"]
fn age_clocks_tick_with_no_ai_and_respect_baby_age_lock() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        for species in ["pig", "cow", "horse", "turtle"] {
            for no_ai in [true, false] {
                for locked in [false, true] {
                    for age in [-2, 2] {
                        let kind = Arc::new(types.types[&format!("minecraft:{species}")].clone());
                        let mut m = Mob::new(1, kind, Vec3::new(4.0, 220.0, 4.0), 0.0);
                        m.no_ai = no_ai;
                        m.no_gravity = true;
                        m.persistent = true;
                        m.extra.age_locked = locked;
                        super::super::finalize::set_age(&mut m, age, None);
                        let (mut test_level, mut events) =
                            (crate::health::TestLevel::new(0), Vec::new());
                        let level = &mut test_level.level();
                        let expected = if age > 0 {
                            [1, 0, 0, 0]
                        } else if locked {
                            [-2, -2, -2, -2]
                        } else {
                            [-1, 0, 0, 0]
                        };
                        for (elapsed, expected_age) in expected.into_iter().enumerate() {
                            let previous_age = m.extra.age;
                            let previous_position = m.position;
                            tick(&mut m, w, level, &mut events);
                            assert_eq!(
                                m.extra.age,
                                expected_age,
                                "{species}: NoAI={no_ai}, AgeLocked={locked}, initial Age={age}, tick={}",
                                elapsed + 1
                            );
                            if no_ai {
                                assert_eq!(m.velocity, Vec3::ZERO);
                                // Growing dimensions can reposition the mob at adulthood.
                                if previous_age != -1 || expected_age != 0 {
                                    assert_eq!(m.position, previous_position);
                                }
                            }
                        }
                        if species == "turtle" && age < 0 && !locked {
                            assert_eq!(
                                events
                                    .iter()
                                    .filter(|event| matches!(
                                        event,
                                        MobEvent::GiftLoot {
                                            table: "minecraft:gameplay/turtle_grow",
                                            ..
                                        }
                                    ))
                                    .count(),
                                1,
                                "growing up drops one scute"
                            );
                        }
                    }
                }
            }
        }
    });
    if !ran {
        eprintln!("age clock regression needs prepared vanilla resources");
    }
}

/// `SkeletonHorse.canAgeUp` and `ZombieHorse.canAgeUp` are `false`, so
/// `AgeableMob.aiStep` never ticks a baby undead horse older: it stays a
/// baby however long it ticks. A baby horse on its last ticks grows up.
#[test]
#[ignore = "daily"]
fn baby_undead_horses_never_grow_up_on_their_ticks() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        for (species, expected) in [
            ("skeleton_horse", [-2, -2, -2, -2]),
            ("zombie_horse", [-2, -2, -2, -2]),
            ("horse", [-1, 0, 0, 0]),
        ] {
            let kind = Arc::new(types.types[&format!("minecraft:{species}")].clone());
            let mut m = Mob::new(1, kind, Vec3::new(4.0, 220.0, 4.0), 0.0);
            m.no_gravity = true;
            m.persistent = true;
            super::super::finalize::set_age(&mut m, -2, None);
            assert!(m.is_baby(), "{species}: starts a baby");
            let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
            let level = &mut test_level.level();
            for expected_age in expected {
                tick(&mut m, w, level, &mut events);
                assert_eq!(m.extra.age, expected_age, "{species}");
            }
            assert_eq!(m.is_baby(), expected[3] < 0, "{species}");
        }
    });
    if !ran {
        eprintln!("undead horse aging regression needs prepared vanilla resources");
    }
}

/// A baby goat `age` ticks from adulthood, from no vanilla data.
fn baby_goat(age: i32) -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:goat".into();
    k.species = Species::Goat;
    let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
    // setAge(-24000) as finalizeSpawn does, whose own crossing is where
    // `Goat.ageBoundaryReached` gives the newborn its 1.0.
    super::super::finalize::set_age(&mut m, age, None);
    m
}

/// `AgeableMob.ageUp` ends in `setAge`, and `setAge` is where
/// `Goat.ageBoundaryReached` sets the attack damage to 2.0 for an adult:
/// feeding a baby goat its last two meals makes it a 2.0 goat, and the
/// meal that leaves it one tick short keeps the baby's 1.0.
#[test]
fn feeding_a_baby_goat_past_its_boundary_sets_the_adult_attack_damage() {
    let mut m = baby_goat(-21);
    assert_eq!(m.attrs.attack_damage, 1.0, "a newborn goat hits for 1");

    // 20 ticks of growth: age -1, still a baby.
    age_up(&mut m, 1, true);
    assert!(m.is_baby());
    assert_eq!(m.attrs.attack_damage, 1.0);

    // The next 20 ticks cross the boundary.
    age_up(&mut m, 1, true);
    assert!(!m.is_baby());
    assert_eq!(m.attrs.attack_damage, 2.0);
}

/// The same crossing on the tick path: `AgeableMob.aiStep` also ages the
/// mob through `setAge`, so a goat on its last baby tick grows up with the
/// adult damage rather than keeping the baby's.
#[test]
#[ignore = "daily"]
fn a_goat_that_grows_up_on_its_tick_gets_the_adult_attack_damage() {
    let mut out: Option<(bool, f32)> = None;
    crate::mobs::world::with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:goat"].clone());
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        // As a natural spawn leaves it, then on its last baby tick.
        super::super::finalize::goat_spawn(&mut m, &mut horizon_core::random::LegacyRandom::new(0));
        super::super::finalize::set_age(&mut m, -1, None);
        let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
        let level = &mut test_level.level();
        tick(&mut m, w, level, &mut events);
        out = Some((m.is_baby(), m.attrs.attack_damage));
    });
    let Some((baby, damage)) = out else {
        return;
    };
    assert!(!baby, "the tick that reaches 0 grows it up");
    assert_eq!(damage, 2.0);
}
