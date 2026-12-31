use super::*;
use crate::mobs::{BreedExperience, world::with_test_world};

#[test]
#[ignore = "daily"]
fn chicken_breeding_coin_precedes_same_tick_egg_with_or_without_listener() {
    #[derive(Debug, Clone)]
    struct SeedAtBreed(Breed);
    impl Goal for SeedAtBreed {
        goal_clone!();
        fn flags(&self) -> u8 {
            MOVE | LOOK
        }
        fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
            true
        }
        fn can_continue(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
            true
        }
        fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
            m.random =
                horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(1));
            self.0.tick(m, cx);
        }
    }
    assert!(with_test_world(&[], |world, types| {
        let kind = Arc::new(types.types["minecraft:chicken"].clone());
        let mut mate = Mob::new(2, kind.clone(), Vec3::new(1.0, 64.0, 0.0), 0.0);
        mate.extra.in_love = 600;
        let partner = [mate.seen(None, &crate::items::Items::empty())];
        for asks_baby_spawn in [false, true] {
            let w = MobWorld {
                goal_host: None,
                asks_baby_spawn,
                mob_drops: false,
                others: &partner,
                ..world.clone()
            };
            let mut parent = Mob::new(1, kind.clone(), Vec3::new(0.0, 64.0, 0.0), 0.0);
            parent.persistent = true;
            parent.extra.in_love = 600;
            parent.extra.egg_time = 1;
            parent.ai.targets.clear();
            parent.ai.goals = GoalSelector {
                goals: vec![Wrapped {
                    priority: 2,
                    running: true,
                    goal: Box::new(SeedAtBreed(Breed {
                        speed: 1.0,
                        partner: Some(2),
                        love_time: reduced(60) - 1,
                    })),
                }],
                locked: [Some(0), Some(0), None, None],
                disabled: 0,
            };
            let mut events = Vec::new();
            parent.tick(
                &w,
                &mut crate::health::TestLevel::new(1).level(),
                &mut events,
            );
            assert!(events.iter().any(|event| matches!(
                event,
                MobEvent::Breed {
                    parent_variant: Some(true),
                    ..
                }
            )));
            assert_eq!(parent.extra.egg_time, 8313);
            assert_eq!(parent.extra.age, 5999);
        }
    }));
}

#[test]
#[ignore = "daily"]
fn variant_and_experience_are_drawn_in_order_before_later_goal_work() {
    assert!(with_test_world(&[], |world, types| {
        for id in [
            "minecraft:pig",
            "minecraft:cow",
            "minecraft:chicken",
            "minecraft:fox",
            "minecraft:cat",
            "minecraft:wolf",
        ] {
            let kind = Arc::new(types.types[id].clone());
            let partner = [Mob::new(2, kind.clone(), Vec3::new(1.0, 64.0, 0.0), 0.0)
                .seen(None, &crate::items::Items::empty())];
            for (ask_mods, mob_drops) in
                [(false, true), (false, false), (true, true), (true, false)]
            {
                let world = MobWorld {
                    goal_host: None,
                    asks_baby_spawn: ask_mods,
                    mob_drops,
                    others: &partner,
                    ..world.clone()
                };
                let mut parent = Mob::new(1, kind.clone(), Vec3::new(0.0, 64.0, 0.0), 0.0);
                parent.random = horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(0),
                );
                let mut goal = Breed {
                    speed: 1.0,
                    partner: Some(2),
                    love_time: reduced(60) - 1,
                };
                let mut events = Vec::new();
                let mut test_level = crate::health::TestLevel::new(1);
                let level = &mut test_level.level();
                let mut cx = Cx {
                    w: &world,
                    level,
                    events: &mut events,
                };
                goal.tick(&mut parent, &mut cx);
                let (choice, experience) = events
                    .iter()
                    .find_map(|event| match event {
                        MobEvent::Breed {
                            parent_variant,
                            experience,
                            ..
                        } => Some((*parent_variant, *experience)),
                        _ => None,
                    })
                    .expect("the animals breed");
                assert_eq!(choice, Some(true), "{id}");
                assert_eq!(
                    experience,
                    if ask_mods || id == "minecraft:fox" {
                        BreedExperience::Deferred
                    } else {
                        // Computed with an independent implementation of the documented
                        // java.util.Random algorithm, not from the game's output.
                        // Seed 0: coat is draw 1, wolf voice draw 2,
                        // XP draw 3 (bits31 = 516548029, remainder 4).
                        BreedExperience::Drawn(mob_drops.then_some(if id == "minecraft:wolf" {
                            5
                        } else {
                            3
                        }))
                    },
                    "{id}"
                );
                assert_eq!(
                    parent.random.state(),
                    if !ask_mods && id == "minecraft:wolf" && mob_drops {
                        67_704_983_304_270 // Java LCG seed 0, draw 3.
                    } else if !ask_mods
                        && (id == "minecraft:wolf" || (mob_drops && id != "minecraft:fox"))
                    {
                        234_029_835_660_143
                    } else {
                        205_749_139_540_596
                    },
                    "{id}"
                );
                if !ask_mods && mob_drops && id != "minecraft:fox" {
                    assert_eq!(
                        parent.random.next_int(),
                        if id == "minecraft:wolf" {
                            -1_690_734_402 // Java LCG seed 0, signed upper 32 bits of draw 4.
                        } else {
                            1_033_096_058
                        },
                        "{id}: same-tick later draw"
                    );
                }
            }
        }
    }));
}
