use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::with_built_test_world;
use horizon_world::registry::BlockRegistry;
use std::sync::Arc;

fn brute(at: Vec3, home: Option<[i32; 3]>) -> Mob {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = Species::PiglinBrute;
    let mut m = Mob::new(1, kind, at, 0.0);
    m.extra.home = home;
    m.on_ground = true;
    m
}
/// A stone floor under the brute, and the chunks the pathfinder reads.
fn build(world: &mut crate::world::World, registry: &BlockRegistry) {
    let stone = registry.default_state("minecraft:stone").unwrap();
    for cx in -4..4 {
        for cz in -4..4 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    for x in -64..64 {
        for z in -64..64 {
            world.set(x, -1, z, stone).unwrap();
        }
    }
}
/// The brute's goals ticked as the AI ticks them (`ai_step` takes the
/// selector out, ticks it and puts it back). Answers whether the walk home
/// started and where its path ends.
fn tick_goals(m: &mut Mob, cx: &mut Cx) -> (bool, Option<[i32; 3]>) {
    let mut goals = std::mem::take(&mut m.ai.goals);
    goals.tick(m, cx);
    let running = goals.is_running("BruteStrollHome");
    m.ai.goals = goals;
    (running, m.ai.nav.path.as_ref().map(|p| p.target))
}
/// `StrollToPoi(HOME, 0.6F, 2, 100)` of the brute's idle movement
/// behaviours, through the goal `register_brute` gives it: a brute more
/// than ten blocks from the spot it spawned at walks back to it, and one
/// that is near home, past a hundred blocks, or without the memory does
/// not.
#[test]
#[ignore = "daily"]
fn a_brute_that_wanders_off_walks_back_home() {
    assert!(
        with_built_test_world(&[], build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            for (label, home, walks) in [
                ("far enough to walk back", Some([24, 0, 0]), true),
                ("near home", Some([5, 0, 0]), false),
                ("past the memory's reach", Some([120, 0, 0]), false),
                ("no home", None, false),
            ] {
                let mut m = brute(Vec3::new(0.5, 0.0, 0.5), home);
                register_brute(&mut m);
                let mut cx = Cx {
                    w,
                    level: &mut test_level.level(),
                    events: &mut events,
                };
                let (running, target) = tick_goals(&mut m, &mut cx);
                if walks {
                    assert!(running, "{label}: the brute sets off home");
                    assert_eq!(target, home, "{label}: and the walk ends at home");
                } else {
                    assert!(!running, "{label}: no walk home");
                    assert_eq!(target, None, "{label}: and no path");
                }
            }
        }),
        "vanilla data is missing"
    );
}
/// `StrollToPoi.nextOkStartTime`: after a try the brute waits 80 ticks before the
/// next one, so a home out of reach is not searched for on every tick.
#[test]
#[ignore = "daily"]
fn a_brute_tries_the_way_home_once_every_80_ticks() {
    assert!(
        with_built_test_world(&[], build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut m = brute(Vec3::new(0.5, 0.0, 0.5), Some([24, 0, 0]));
            let mut goal = BruteStrollHome { next_ok: 0 };
            assert!(goal.can_use(&mut m, &mut cx), "the first try finds a path");
            m.ai.pending_path = None;
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "no second search in the same 80 ticks"
            );
            assert_eq!(goal.next_ok, w.game_time + 80);
        }),
        "vanilla data is missing"
    );
}
/// `SetWalkTargetFromLookTarget.create(speed, 3)`: a hoglin walks toward
/// what it looks at within 8, a piglin does the same unless it sees a
/// loved item, and neither walks to what is already within 3 or past 8.
#[test]
#[ignore = "daily"]
fn a_piglin_and_hoglin_walk_toward_what_they_look_at() {
    let items = crate::items::Items::empty();
    let other = |id: u32, species: Species, x: f64| {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(id, kind, Vec3::new(x, 0.0, 0.5), 0.0).seen(None, &items)
    };
    let walker = |species: Species, sees_loved: bool| {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
        m.on_ground = true;
        m.extra.piglin.activity = Activity::Idle;
        m.extra.piglin.sees_loved = sees_loved;
        m
    };
    let near = [other(2, Species::Piglin, 5.5)];
    assert!(
        with_built_test_world(&near, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut hoglin_goal = WalkToLookTarget::new(0.4, false);
            let mut hoglin = walker(Species::Hoglin, false);
            assert!(hoglin_goal.can_use(&mut hoglin, &mut cx), "hoglin at 5");
            hoglin_goal.start(&mut hoglin, &mut cx);
            assert_eq!(hoglin.ai.nav.speed_modifier, 0.4);
            hoglin.position = Vec3::new(4.5, 0.0, 0.5);
            assert!(
                !hoglin_goal.can_continue(&mut hoglin, &mut cx),
                "the target came within 3 blocks: the approach stops"
            );
            // Manhattan, not Euclidean: 2.95 blocks away diagonally is
            // still 4 blocks off, so the approach has not arrived.
            hoglin.position = Vec3::new(2.9, 0.0, 1.9);
            assert!(
                hoglin_goal.can_continue(&mut hoglin, &mut cx),
                "diagonal 4 blocks off: not reached yet"
            );
            hoglin.position = Vec3::new(0.5, 0.0, 0.5);
            assert!(
                hoglin_goal.can_continue(&mut hoglin, &mut cx),
                "still approaching from 5 blocks away"
            );
            let mut piglin_goal = WalkToLookTarget::new(0.6, true);
            let mut piglin = walker(Species::Piglin, false);
            assert!(piglin_goal.can_use(&mut piglin, &mut cx), "piglin at 5");
            let mut admiring = walker(Species::Piglin, true);
            let mut loved_goal = WalkToLookTarget::new(0.6, true);
            assert!(
                !loved_goal.can_use(&mut admiring, &mut cx),
                "seeing a loved item gates the walk off"
            );
        }),
        "vanilla data is missing"
    );
    let close = [other(2, Species::Piglin, 2.0)];
    assert!(
        with_built_test_world(&close, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = walker(Species::Hoglin, false);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget::new(0.4, false);
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "already within the close-enough distance"
            );
        }),
        "vanilla data is missing"
    );
    let far = [other(2, Species::Piglin, 20.5)];
    assert!(
        with_built_test_world(&far, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = walker(Species::Hoglin, false);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget::new(0.4, false);
            assert!(!goal.can_use(&mut m, &mut cx), "past the look range");
        }),
        "vanilla data is missing"
    );
    // The nearest visible entity is already within 3: it blocks the
    // approach instead of the hoglin picking a farther one.
    let blocked = [
        other(2, Species::Piglin, 2.0),
        other(3, Species::Piglin, 5.5),
    ];
    assert!(
        with_built_test_world(&blocked, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = walker(Species::Hoglin, false);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget::new(0.4, false);
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the nearest entity is already within 3 blocks"
            );
        }),
        "vanilla data is missing"
    );
    // A visible but unreachable target (walled off): no path is forced,
    // and the search backs off instead of re-running every tick.
    fn walled(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
        build(world, registry);
        let stone = registry.default_state("minecraft:stone").unwrap();
        for z in -3..=3 {
            for y in 0..=3 {
                world.set(2, y, z, stone).unwrap();
            }
        }
    }
    let walled_off = [other(2, Species::Piglin, 5.5)];
    assert!(
        with_built_test_world(&walled_off, walled, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = walker(Species::Hoglin, false);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget::new(0.4, false);
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the target cannot be reached"
            );
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "and the failed search backs off"
            );
        }),
        "vanilla data is missing"
    );
}

/// `InteractWith.of(PIGLIN, 8, ..., 0.6, 2)` and its `PIGLIN_BRUTE` twin:
/// a brute walks to the nearest visible piglin or brute within 8 blocks
/// at 0.6, and goes to neither one already within 2 nor one past 8.
#[test]
#[ignore = "daily"]
fn a_brute_visits_a_nearby_piglin_or_brute() {
    let items = crate::items::Items::empty();
    let other = |id: u32, species: Species, x: f64| {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(id, kind, Vec3::new(x, 0.0, 0.5), 0.0).seen(None, &items)
    };
    let near_piglin = [other(2, Species::Piglin, 5.5)];
    assert!(
        with_built_test_world(&near_piglin, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = BruteVisit::new(Species::Piglin);
            assert!(goal.can_use(&mut m, &mut cx), "a piglin 5 blocks away");
            goal.start(&mut m, &mut cx);
            assert_eq!(m.ai.nav.speed_modifier, 0.6, "InteractWith walks at 0.6");
            let mut brute_goal = BruteVisit::new(Species::PiglinBrute);
            assert!(!brute_goal.can_use(&mut m, &mut cx), "no brute is near");
        }),
        "vanilla data is missing"
    );
    let far_piglin_near_brute = [
        other(2, Species::Piglin, 20.5),
        other(3, Species::PiglinBrute, 5.5),
    ];
    assert!(
        with_built_test_world(&far_piglin_near_brute, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut piglin_goal = BruteVisit::new(Species::Piglin);
            assert!(
                !piglin_goal.can_use(&mut m, &mut cx),
                "the piglin is past 8 blocks"
            );
            let mut brute_goal = BruteVisit::new(Species::PiglinBrute);
            assert!(brute_goal.can_use(&mut m, &mut cx), "a brute 5 blocks away");
        }),
        "vanilla data is missing"
    );
    let close_piglin = [other(2, Species::Piglin, 2.0)];
    assert!(
        with_built_test_world(&close_piglin, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = BruteVisit::new(Species::Piglin);
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "already within the close-enough distance"
            );
        }),
        "vanilla data is missing"
    );
    // The piglin twin (`PiglinAi`): a piglin walks to a piglin the same way.
    assert!(
        with_built_test_world(&near_piglin, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut kind = kind();
            Arc::make_mut(&mut kind).species = Species::Piglin;
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
            m.on_ground = true;
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = BruteVisit::new(Species::Piglin);
            assert!(
                goal.can_use(&mut m, &mut cx),
                "a piglin 5 blocks away is visited"
            );
        }),
        "vanilla data is missing"
    );
    // Within the path's arrival tolerance (block-Manhattan 2) though past
    // 2 blocks entity-to-entity: no visit starts (it could not advance).
    let stub = [other(2, Species::Piglin, 5.99)];
    assert!(
        with_built_test_world(&stub, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = brute(Vec3::new(3.5, 0.0, 0.5), None);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = BruteVisit::new(Species::Piglin);
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "2.49 blocks away but inside the arrival tolerance"
            );
        }),
        "vanilla data is missing"
    );
    // The nearest visible piglin is already close: it blocks the visit
    // instead of the brute picking a farther piglin.
    let blocked = [
        other(2, Species::Piglin, 2.0),
        other(3, Species::Piglin, 5.5),
    ];
    assert!(
        with_built_test_world(&blocked, build, |w, _| {
            let mut test_level = crate::health::TestLevel::new(3);
            let mut events = Vec::new();
            let mut m = brute(Vec3::new(0.5, 0.0, 0.5), None);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = BruteVisit::new(Species::Piglin);
            assert!(
                !goal.can_use(&mut m, &mut cx),
                "the nearest piglin is already within 2 blocks"
            );
        }),
        "vanilla data is missing"
    );
}

/// `PiglinBruteAi.wasHurtBy` erases nothing: a hit does not cost the brute
/// the home it walks back to. `PiglinAi.wasHurtBy` erases
/// CELEBRATE_LOCATION, which is the same field for a piglin.
#[test]
#[ignore = "daily"]
fn a_hit_leaves_the_brutes_home_alone() {
    assert!(
        with_built_test_world(&[], build, |w, _| {
            let mut lr = crate::mobs::world::level_random(5);
            let mut events = Vec::new();
            let mut m = brute(Vec3::new(0.5, 0.0, 0.5), Some([24, 0, 0]));
            piglin_hurt(&mut m, w, &mut lr, &mut events, Who::Mob(999));
            assert_eq!(m.extra.home, Some([24, 0, 0]), "the brute keeps it");
            let mut kind = kind();
            Arc::make_mut(&mut kind).species = Species::Piglin;
            let mut piglin = Mob::new(2, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
            piglin.extra.home = Some([24, 0, 0]);
            piglin_hurt(&mut piglin, w, &mut lr, &mut events, Who::Mob(999));
            assert_eq!(piglin.extra.home, None, "the piglin drops its celebration");
        }),
        "vanilla data is missing"
    );
}
/// `ATE_RECENTLY` is separate from hunt cooldown and shields in offhand are retained.
#[test]
fn piglin_eat_separate_from_hunt_timer_and_retains_shield() {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = Species::Piglin;
    let mut piglin = Mob::new(3, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
    piglin.extra.piglin.hunt_wait = Some(1200);
    eat(&mut piglin);
    assert_eq!(piglin.extra.piglin.hunt_wait, Some(1200));
    assert!(has_eaten_recently(&piglin));
    piglin.extra.set_slot_id(
        horizon_items::equipment::OFFHAND,
        Some("minecraft:shield".into()),
    );
    stop_admiring(&mut piglin);
    assert_eq!(piglin.extra.off_hand_id(), Some("minecraft:shield"));
}
