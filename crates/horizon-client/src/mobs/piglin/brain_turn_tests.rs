use super::*;
use crate::mobs::{ai, world::with_test_world};
use horizon_core::random::EntityRandom;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn skipped_turns_hold_sensing_admiration_and_conversion() {
    let ran = with_test_world(&[], |w, types| {
        for (name, sensors) in [("minecraft:piglin", 5), ("minecraft:hoglin", 4)] {
            let mut m = Mob::with_random(
                1,
                Arc::new(types.types[name].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
                EntityRandom::own(LegacyRandom::new(0)),
            );
            let mut control = LegacyRandom::new(0);
            let _ = control.next_float(); // LivingEntity's yaw precedes makeBrain.
            let mut first_scan = 0;
            for _ in 0..sensors {
                first_scan = control.next_int_bound(20).unwrap().max(1);
            }
            assert_eq!(
                m.random.next_int(),
                control.next_int(),
                "{name} sensor draws"
            );
            let piglin = m.species() == Species::Piglin;
            m.persistent = true;
            m.age = 18; // The former age + id schedule scans on the paused tick.
            m.extra.repellent = Some([40, 64, 0]);
            m.extra.counter2 = CONVERSION - first_scan;
            if piglin {
                m.extra.piglin.hunt_wait = Some(100);
                hold_in_offhand(&mut m, crate::items::ItemStack::new(BARTERING_ITEM, 1));
                m.extra.using_item = first_scan;
                m.extra.piglin.admire_disabled = 40;
                m.extra.piglin.walk_off = 30;
                m.extra.piglin.ate_recently = 20;
                m.extra.piglin.activity = Activity::Admire;
            } else {
                m.extra.ints[0] = 100;
                m.extra.anim_ticks = 3;
            }
            let mut level = crate::health::TestLevel::new(7);
            let mut events = Vec::new();
            // Pause once before the first turn and again just before
            // the due scan. Neither pause may consume a sensor turn.
            for turn in 0..=first_scan {
                if turn == 0 || turn == first_scan - 1 {
                    m.ai.ai_paused = true;
                    ai::tick(&mut m, w, &mut level.level(), &mut events);
                    m.ai.ai_paused = false;
                    if !piglin && turn == 0 {
                        assert_eq!(m.extra.anim_ticks, 2, "animation is not brain work");
                    }
                }
                assert_eq!(m.extra.counter2, CONVERSION - first_scan + turn);
                if piglin {
                    assert_eq!(m.extra.piglin.hunt_wait, Some(i64::from(100 - turn)));
                    assert_eq!(m.extra.using_item, first_scan - turn);
                    assert_eq!(m.extra.piglin.admire_disabled, 40 - turn);
                    assert_eq!(m.extra.piglin.walk_off, 30 - turn);
                    assert_eq!(m.extra.piglin.ate_recently, 20 - turn);
                } else {
                    assert_eq!(m.extra.ints[0], 100 - turn);
                }
                assert_eq!(m.extra.repellent.is_none(), turn == first_scan, "{name}");
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(e, MobEvent::FinishAdmiring { .. }))
                        .count(),
                    usize::from(piglin && turn == first_scan)
                );
                assert!(!m.removed);
                if turn == first_scan {
                    assert_eq!(m.extra.piglin.activity, Activity::Idle);
                }
                ai::tick(&mut m, w, &mut level.level(), &mut events);
            }
            assert!(m.removed);
            let kind = if piglin {
                "minecraft:zombified_piglin"
            } else {
                "minecraft:zoglin"
            };
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::Convert { kind: to, .. } if *to == kind))
            );
        }
    });
    assert!(ran, "vanilla data is missing");
}

#[test]
#[ignore = "daily"]
fn loaded_hunt_wait_counts_brain_turns_and_does_not_resurrect() {
    use crate::entity_nbt::{mob_from_nbt, mob_to_nbt};
    use horizon_core::nbt::Tag;
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:piglin"].clone());
        let types = [(kind.id.clone(), kind)].into();
        let saved = Tag::compound([
            ("id", Tag::String("minecraft:piglin".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.5f64.to_bits()),
                    Tag::Double(64.0f64.to_bits()),
                    Tag::Double(0.5f64.to_bits()),
                ]),
            ),
            (
                "Brain",
                Tag::compound([(
                    "memories",
                    Tag::compound([
                        (
                            "minecraft:hunted_recently",
                            Tag::compound([("value", Tag::Byte(1)), ("ttl", Tag::Long(2))]),
                        ),
                        ("audit:keep", Tag::compound([("value", Tag::Int(7))])),
                    ]),
                )]),
            ),
        ]);
        let mut m = mob_from_nbt(&saved, &types, 2, None).unwrap();
        let mut level = crate::health::TestLevel::new(0);
        for remaining in [Some(2), Some(1), Some(0), None] {
            let current = mob_to_nbt(&m, [42, 43, 44, 45], Some(&saved), None, |_| None);
            let memories = current.get("Brain").unwrap().get("memories").unwrap();
            assert_eq!(
                memories.get("minecraft:hunted_recently"),
                remaining
                    .map(|ttl| Tag::compound([("value", Tag::Byte(1)), ("ttl", Tag::Long(ttl))]))
                    .as_ref()
            );
            let reloaded = mob_from_nbt(&current, &types, 3, None).unwrap();
            assert_eq!(
                reloaded.seen(None, w.items.unwrap()).hunted_recently,
                remaining.is_some_and(|v| v > 0)
            );
            assert_eq!(
                memories.get("audit:keep"),
                Some(&Tag::compound([("value", Tag::Int(7))]))
            );
            ai::tick(&mut m, w, &mut level.level(), &mut Vec::new());
        }
        // Long TTLs must not become permanent through an int cast, and
        // an absent TTL must not turn into a finite wait after a tick.
        for (ttl, after) in [(1_i64 << 40, (1_i64 << 40) - 1), (i64::MAX, i64::MAX)] {
            m.extra.piglin.hunt_wait = Some(ttl);
            let current = mob_to_nbt(&m, [42, 43, 44, 45], None, None, |_| None);
            let wait = current
                .get("Brain")
                .unwrap()
                .get("memories")
                .unwrap()
                .get("minecraft:hunted_recently")
                .unwrap();
            assert_eq!(wait.get("ttl").is_none(), ttl == i64::MAX);
            let mut reloaded = mob_from_nbt(&current, &types, 3, None).unwrap();
            ai::tick(&mut reloaded, w, &mut level.level(), &mut Vec::new());
            assert_eq!(reloaded.extra.piglin.hunt_wait, Some(after));
        }
    });
    assert!(ran, "vanilla data is missing");
}

#[test]
#[ignore = "daily"]
fn a_fresh_scan_starts_one_retreat_before_activity_selection() {
    let ran = with_test_world(&[], |w, types| {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let mob = |name: &str, id, pos| Mob::new(id, Arc::new(types.types[name].clone()), pos, 0.0);
        let mut m = mob("minecraft:piglin", 1, at);
        m.extra.age = -100;
        m.extra.piglin.sense_in = 1;
        let skeleton = mob("minecraft:wither_skeleton", 2, Vec3::new(4.5, 64.0, 0.5));
        let zombie = mob("minecraft:zombified_piglin", 3, Vec3::new(2.5, 64.0, 0.5));
        let items = w.items.unwrap();
        let others = [skeleton.seen(None, items), zombie.seen(None, items)];
        let mut w = w.clone();
        w.others = &others;
        let mut level = crate::health::TestLevel::new(7);
        let mut control = level.random().clone();
        let _ = control.next_int_bound(41).unwrap();
        let mut events = Vec::new();
        for _ in 0..2 {
            let mut cx = Cx {
                w: &w,
                level: &mut level.level(),
                events: &mut events,
            };
            brain_step(&mut m, &mut cx);
            assert_eq!(m.extra.piglin.activity, Activity::Avoid);
            assert_eq!(avoid_target(&m), Some(Who::Mob(2)));
        }
        assert_eq!(level.random().next_int(), control.next_int());
    });
    assert!(ran, "vanilla data is missing");
}

#[test]
#[ignore = "daily"]
fn a_brute_rolls_its_growl_once_before_converting() {
    let ran = with_test_world(&[], |w, types| {
        let mut m = Mob::new(
            1,
            Arc::new(types.types["minecraft:piglin_brute"].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        let mut w = w.clone();
        w.player = Some(crate::mobs::world::test_player(Vec3::new(5.0, 64.0, 0.0)));
        m.ai.target = Some(Who::Player);
        // Already fighting, so entering the activity cannot produce the growl.
        m.extra.piglin.activity = Activity::Fight;
        m.extra.counter2 = CONVERSION;
        let mut level = crate::health::TestLevel::new(7);
        *level.random() = crate::mobs::world::level_random(5120);
        let mut control = level.random().clone();
        assert!(control.next_float() < 0.0125);
        let mut events = Vec::new();
        ai::tick(&mut m, &w, &mut level.level(), &mut events);
        assert_eq!(level.random().next_int(), control.next_int());
        let growl = events
            .iter()
            .position(|e| matches!(e, MobEvent::Sound("entity.piglin_brute.angry", ..)))
            .expect("growl from the fight roll");
        let conversion = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    MobEvent::Convert {
                        kind: "minecraft:zombified_piglin",
                        ..
                    }
                )
            })
            .expect("conversion");
        assert!(growl < conversion);
    });
    assert!(ran, "vanilla data is missing");
}
