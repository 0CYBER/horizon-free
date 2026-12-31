use super::*;
use crate::mobs::world::with_test_world;

#[test]
#[ignore = "daily"]
fn zombie_horse_sunburn_checks_body_not_head() {
    assert!(with_test_world(&[], |world, types| {
        let mut world = world.clone();
        world.monsters_burn = true;
        let mut horse = Mob::new(
            1,
            std::sync::Arc::new(types.types["minecraft:zombie_horse"].clone()),
            Vec3::ZERO,
            0.0,
        );
        horse.extra.set_slot_id(
            horizon_items::equipment::HEAD,
            Some("minecraft:iron_helmet".into()),
        );
        let mut events = Vec::new();
        for _ in 0..1000 {
            burn_undead(&mut horse, &world, &mut events);
        }
        assert!(horse.fire_ticks > 0);
        assert!(events.is_empty());
        horse.fire_ticks = 0;
        horse
            .extra
            .set_body(Some("minecraft:leather_horse_armor".into()));
        for _ in 0..1000 {
            burn_undead(&mut horse, &world, &mut events);
        }
        assert_eq!(horse.fire_ticks, 0);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, MobEvent::SunProtectionWear { .. }))
        );
    }));
}

/// `Mob.aiStep` reads `#minecraft:burn_in_daylight` as the world's packs
/// bind it: a pack that holds only the pig makes the pig burn at noon and
/// the zombie not.
#[test]
#[ignore = "daily"]
fn a_data_pack_burn_in_daylight_tag_chooses_who_burns() {
    assert!(with_test_world(&[], |world, types| {
        let burns = |kind: &str, w: &MobWorld| {
            let kind = std::sync::Arc::new(types.types[kind].clone());
            let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
            let mut events = Vec::new();
            for _ in 0..1000 {
                burn_undead(&mut m, w, &mut events);
            }
            m.fire_ticks > 0
        };
        let mut day = world.clone();
        day.monsters_burn = true;
        assert!(burns("minecraft:zombie", &day), "the game's own tag");
        assert!(!burns("minecraft:pig", &day), "the game's own tag");
        let pack: std::collections::HashMap<_, std::collections::HashSet<_>> =
            std::collections::HashMap::from([(
                "minecraft:burn_in_daylight".to_owned(),
                ["minecraft:pig".to_owned()].into(),
            )]);
        day.entity_tags = Some(&pack);
        assert!(burns("minecraft:pig", &day), "the pack's tag");
        assert!(!burns("minecraft:zombie", &day), "the pack's tag");
    }));
}

#[test]
#[ignore = "daily"]
fn leather_body_armor_prevents_freezing() {
    assert!(with_test_world(&[], |w, types| {
        let mut horse = Mob::new(
            1,
            std::sync::Arc::new(types.types["minecraft:horse"].clone()),
            Vec3::ZERO,
            0.0,
        );
        assert!(can_freeze(&horse, w));
        horse
            .extra
            .set_body(Some("minecraft:leather_horse_armor".into()));
        assert!(!can_freeze(&horse, w));
        horse
            .extra
            .set_body(Some("minecraft:iron_horse_armor".into()));
        assert!(can_freeze(&horse, w));
        let immune = std::collections::HashMap::from([(
            "minecraft:immune_to_freezing".to_owned(),
            std::collections::HashSet::from(["minecraft:pig".to_owned()]),
        )]);
        let packed = MobWorld {
            entity_tags: Some(&immune),
            ..w.clone()
        };
        let pig = Mob::new(
            2,
            std::sync::Arc::new(types.types["minecraft:pig"].clone()),
            Vec3::ZERO,
            0.0,
        );
        assert!(can_freeze(&pig, w), "a pig freezes with the game's tag");
        assert!(!can_freeze(&pig, &packed), "the pack's immune tag");
        let zombie = Mob::new(
            3,
            std::sync::Arc::new(types.types["minecraft:zombie"].clone()),
            Vec3::ZERO,
            0.0,
        );
        assert!(
            !can_freeze(&zombie, w),
            "a zombie is immune with the game's tag"
        );
        assert!(
            can_freeze(&zombie, &packed),
            "the pack replaces the game's tag, zombie no longer immune"
        );
    }));
}

/// What a mob holds and wears, by `EquipmentSlot`: the hand's item, the
/// worn armour's stack (a dyed piece keeps its colour), a horse's
/// armour in the body slot and its saddle, and nothing else.
#[test]
#[ignore = "daily"]
fn a_mobs_equipment_is_listed_by_slot() {
    assert!(
        with_test_world(&[], |_, types| {
            let mob = |name: &str| {
                Mob::new(
                    1,
                    std::sync::Arc::new(types.types[name].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                )
            };
            let mut zombie = mob("minecraft:zombie");
            assert!(zombie.equipment_stacks().iter().all(Option::is_none));
            zombie
                .extra
                .set_main_hand(Some(std::sync::Arc::from("minecraft:iron_sword")));
            zombie.extra.set_slot_id(
                horizon_items::equipment::FEET,
                Some(std::sync::Arc::from("minecraft:iron_boots")),
            );
            let worn = zombie.equipment_stacks();
            assert_eq!(
                worn[0].as_ref().unwrap().item.as_ref(),
                "minecraft:iron_sword"
            );
            assert_eq!(
                worn[2].as_ref().unwrap().item.as_ref(),
                "minecraft:iron_boots"
            );
            assert_eq!(worn.iter().flatten().count(), 2);
            let mut horse = mob("minecraft:horse");
            horse
                .extra
                .set_body(Some(std::sync::Arc::from("minecraft:iron_horse_armor")));
            horse.set_saddle(Some(crate::items::ItemStack::new("minecraft:saddle", 1)));
            let gear = horse.equipment_stacks();
            assert_eq!(
                gear[6].as_ref().unwrap().item.as_ref(),
                "minecraft:iron_horse_armor"
            );
            assert_eq!(gear[7].as_ref().unwrap().item.as_ref(), "minecraft:saddle");
            assert!(gear[5].is_none());
        }),
        "vanilla data is missing"
    );
}

/// `Entity.push(Entity)` returns at once for `isPassengerOfSameVehicle`
/// (the same `getRootVehicle`): a camel and the husk on its back, seated
/// half a block toward its front and so inside its box, never push each
/// other (#3199). The camel still pushes a mob that only overlaps it.
#[test]
#[ignore = "daily"]
fn a_camel_and_its_rider_never_push_each_other() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    // The mobs the camel pushes, and its velocity after, with these mobs
    // around: a husk on its back, and a zombie standing in its back half.
    let mut push = |zombie_too: bool| {
        let mut out = None;
        let mut riders = Vec::new();
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id: u32, name: &str, at: Vec3| {
                    Mob::new(id, std::sync::Arc::new(types.types[name].clone()), at, 0.0)
                };
                let mut camel = mob(1, "minecraft:camel", Vec3::new(0.5, 64.0, 0.5));
                let mut husk = mob(2, "minecraft:husk", Vec3::new(0.5, 65.5, 1.0));
                camel.extra.rider = Some(husk.id);
                husk.extra.mount = Some(camel.id);
                riders.push(husk.seen(None, &crate::items::Items::empty()));
                if zombie_too {
                    riders.push(
                        mob(3, "minecraft:zombie", Vec3::new(0.5, 64.0, 0.0))
                            .seen(None, &crate::items::Items::empty()),
                    );
                }
                out = Some(camel);
            }),
            "vanilla data is missing"
        );
        let mut camel = out?;
        let mut events = Vec::new();
        assert!(
            with_test_world(&riders, |w, _| {
                push_entities(&mut camel, w, level, &mut events)
            }),
            "vanilla data is missing"
        );
        let pushed: Vec<u32> = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Push {
                    target: Who::Mob(id),
                    ..
                } => Some(*id),
                _ => None,
            })
            .collect();
        Some((pushed, camel.velocity))
    };
    let Some((pushed, velocity)) = push(false) else {
        return;
    };
    assert_eq!(pushed, Vec::<u32>::new(), "the camel pushes its own rider");
    assert_eq!(velocity, Vec3::ZERO, "its rider pushes the camel");
    let (pushed, _) = push(true).unwrap();
    assert_eq!(pushed, vec![3], "the camel pushes the zombie");
}

/// The server's collision cap (`[entities] max_collisions`): in a pen of twelve chickens one
/// pushes every other (11) with no cap, and exactly the first N in vanilla's order with a cap
/// of N, skipping a chicken that already had N pushes this tick.
#[test]
#[ignore = "daily"]
fn a_mob_in_a_crowded_pen_pushes_at_most_the_cap() {
    let mut pen = None;
    assert!(
        with_test_world(&[], |_, types| {
            let chicken = |id: u32| {
                // All inside one another's boxes, none exactly on the pusher.
                let at = Vec3::new(0.5 + f64::from(id) * 0.02, 64.0, 0.5);
                Mob::new(
                    id,
                    std::sync::Arc::new(types.types["minecraft:chicken"].clone()),
                    at,
                    0.0,
                )
            };
            pen = Some((0..12).map(chicken).collect::<Vec<_>>());
        }),
        "vanilla data is missing"
    );
    let Some(pen) = pen else {
        return;
    };
    let pushed = |cap: u32, crowd: &[crate::mobs::Seen]| {
        let mut pusher = pen[0].clone();
        let mut events = Vec::new();
        super::super::push::with_cap(cap, || {
            with_test_world(crowd, |w, _| {
                let mut level = crate::health::TestLevel::new(0);
                push_entities(&mut pusher, w, &mut level.level(), &mut events)
            })
        });
        let ids: Vec<u32> = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Push {
                    target: Who::Mob(id),
                    ..
                } => Some(*id),
                _ => None,
            })
            .collect();
        // What the loop reports for the counts that follow.
        assert_eq!(pusher.pushed, if cap > 0 { ids.clone() } else { vec![] });
        ids
    };
    let mut crowd: Vec<crate::mobs::Seen> = pen
        .iter()
        .map(|m| m.seen(None, &crate::items::Items::empty()))
        .collect();
    assert_eq!(pushed(0, &crowd), (1..12).collect::<Vec<u32>>());
    assert_eq!(pushed(3, &crowd), vec![1, 2, 3]);
    // Chickens 1 and 2 have taken 3 pushes already: skipped, the next ones are pushed.
    crowd[1].collisions = 3;
    crowd[2].collisions = 3;
    assert_eq!(pushed(3, &crowd), vec![3, 4, 5]);
    // The pusher's own count includes what it received: two left of three.
    crowd[0].collisions = 1;
    assert_eq!(pushed(3, &crowd), vec![3, 4]);
    crowd[0].collisions = 3;
    assert!(pushed(3, &crowd).is_empty());
    // Off, the counts are not read.
    assert_eq!(pushed(0, &crowd), (1..12).collect::<Vec<u32>>());
}

/// MSPT of one tick of a crowded chicken pen with the cap off and at 8 (run by hand with
/// `--ignored --nocapture`; needs the vanilla data). It measures the pushes a mob gives; the
/// received counts the mob loop adds are not simulated.
#[test]
#[ignore]
fn collision_cap_cost() {
    for n in [50u32, 100, 200] {
        let mut pen = None;
        with_test_world(&[], |_, types| {
            let ty = std::sync::Arc::new(types.types["minecraft:chicken"].clone());
            pen = Some(
                (0..n)
                    .map(|id| {
                        let at = Vec3::new(
                            0.5 + f64::from(id % 7) * 0.05,
                            64.0,
                            0.5 + f64::from(id / 7 % 7) * 0.05 + f64::from(id) * 0.0001,
                        );
                        Mob::new(id, ty.clone(), at, 0.0)
                    })
                    .collect::<Vec<_>>(),
            );
        });
        let Some(mut pen) = pen else {
            return;
        };
        for cap in [0u32, 8] {
            let crowd: Vec<crate::mobs::Seen> = pen
                .iter()
                .map(|m| m.seen(None, &crate::items::Items::empty()))
                .collect();
            let t = std::time::Instant::now();
            super::super::push::with_cap(cap, || {
                with_test_world(&crowd, |w, _| {
                    let mut events = Vec::new();
                    let mut level = crate::health::TestLevel::new(0);
                    for m in pen.iter_mut() {
                        events.clear();
                        push_entities(m, w, &mut level.level(), &mut events);
                        m.pushed.clear();
                    }
                })
            });
            println!(
                "{n} chickens, cap {cap}: {:.3} ms",
                t.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}

#[test]
#[ignore = "daily"]
fn sleeping_villager_vetoes_only_pushes_received_during_other_mobs_ticks() {
    let mut pair = None;
    let ran = with_test_world(&[], |_, types| {
        let make = |id, name: &str, x| {
            Mob::new(
                id,
                std::sync::Arc::new(types.types[name].clone()),
                Vec3::new(x, 64.0, 0.5),
                0.0,
            )
        };
        let mut villager = make(1, "minecraft:villager", 0.5);
        villager.extra.ints[1] = 1;
        pair = Some((villager, make(2, "minecraft:cow", 0.9)));
    });
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
    let Some((mut villager, mut cow)) = pair else {
        return;
    };
    let mut events = Vec::new();
    let ran = with_test_world(
        &[villager.seen(None, &crate::items::Items::empty())],
        |w, _| {
            push_entities(
                &mut cow,
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut events,
            );
        },
    );
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
    assert!(events.is_empty());
    assert_eq!(cow.velocity, Vec3::ZERO);

    let ran = with_test_world(&[cow.seen(None, &crate::items::Items::empty())], |w, _| {
        push_entities(
            &mut villager,
            w,
            &mut crate::health::TestLevel::new(0).level(),
            &mut events,
        );
    });
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
    assert!(events.iter().any(|e| matches!(
        e,
        MobEvent::Push {
            target: Who::Mob(2),
            ..
        }
    )));
    assert!(villager.velocity.x < 0.0);
}

#[test]
#[ignore = "daily"]
fn sleeping_fox_vetoes_pushes_received_during_other_mobs_ticks() {
    let mut pair = None;
    let ran = with_test_world(&[], |_, types| {
        let make = |id, name: &str, x| {
            Mob::new(
                id,
                std::sync::Arc::new(types.types[name].clone()),
                Vec3::new(x, 64.0, 0.5),
                0.0,
            )
        };
        let mut fox = make(1, "minecraft:fox", 0.5);
        fox.extra.ints[0] |= super::super::fox::SLEEPING;
        pair = Some((fox, make(2, "minecraft:cow", 0.9)));
    });
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
    let Some((mut fox, mut cow)) = pair else {
        return;
    };
    let mut events = Vec::new();
    let ran = with_test_world(&[fox.seen(None, &crate::items::Items::empty())], |w, _| {
        push_entities(
            &mut cow,
            w,
            &mut crate::health::TestLevel::new(0).level(),
            &mut events,
        );
    });
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
    assert!(events.is_empty());
    assert_eq!(cow.velocity, Vec3::ZERO);

    fox.extra.ints[0] &= !super::super::fox::SLEEPING;
    let ran = with_test_world(&[fox.seen(None, &crate::items::Items::empty())], |w, _| {
        push_entities(
            &mut cow,
            w,
            &mut crate::health::TestLevel::new(0).level(),
            &mut events,
        );
    });
    // Without the vanilla data under .local/horizon-client the world
    // cannot be built: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
    assert!(events.iter().any(|e| matches!(
        e,
        MobEvent::Push {
            target: Who::Mob(1),
            ..
        }
    )));
}

#[test]
#[ignore = "daily"]
fn a_ridden_horse_is_not_pushed_but_still_pushes() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let pair = |ridden: bool| {
        let mut out = None;
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id: u32, name: &str, at: Vec3| {
                    Mob::new(id, std::sync::Arc::new(types.types[name].clone()), at, 0.0)
                };
                let mut horse = mob(1, "minecraft:horse", Vec3::new(0.5, 64.0, 0.5));
                if ridden {
                    horse.extra.rider = Some(3);
                }
                let cow = mob(2, "minecraft:cow", Vec3::new(1.4, 64.0, 0.5));
                out = Some((horse, cow));
            }),
            "vanilla data is missing"
        );
        out
    };
    let pushed = |events: &[MobEvent]| -> Vec<u32> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Push {
                    target: Who::Mob(id),
                    ..
                } => Some(*id),
                _ => None,
            })
            .collect()
    };
    let Some((mut horse, cow)) = pair(true) else {
        return;
    };
    let mut events = Vec::new();
    assert!(
        with_test_world(&[cow.seen(None, &crate::items::Items::empty())], |w, _| {
            push_entities(&mut horse, w, level, &mut events)
        }),
        "vanilla data is missing"
    );
    assert_eq!(pushed(&events), vec![2], "the ridden horse pushes the cow");
    assert_eq!(
        horse.velocity,
        Vec3::ZERO,
        "the cow pushes the ridden horse"
    );

    let (horse, mut cow) = pair(true).unwrap();
    let mut events = Vec::new();
    assert!(
        with_test_world(
            &[horse.seen(None, &crate::items::Items::empty())],
            |w, _| push_entities(&mut cow, w, level, &mut events),
        ),
        "vanilla data is missing"
    );
    assert_eq!(
        pushed(&events),
        Vec::<u32>::new(),
        "the cow pushes the ridden horse"
    );
    assert_eq!(cow.velocity, Vec3::ZERO, "a ridden horse is not pushable");

    let (horse, mut cow) = pair(false).unwrap();
    let mut events = Vec::new();
    assert!(
        with_test_world(
            &[horse.seen(None, &crate::items::Items::empty())],
            |w, _| push_entities(&mut cow, w, level, &mut events),
        ),
        "vanilla data is missing"
    );
    assert_eq!(
        pushed(&events),
        vec![1],
        "the cow pushes a horse nobody rides"
    );
}
