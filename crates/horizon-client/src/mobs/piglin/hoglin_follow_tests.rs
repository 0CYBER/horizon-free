use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::with_built_test_world;
use horizon_world::registry::BlockRegistry;
use std::sync::Arc;

fn hoglin(id: u32, at: Vec3, age: i32) -> Mob {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = Species::Hoglin;
    let mut m = Mob::new(id, kind, at, 0.0);
    m.extra.age = age;
    m.on_ground = true;
    m
}

fn seen(m: &Mob) -> crate::mobs::Seen {
    m.seen(None, &crate::items::Items::empty())
}

/// A stone floor at y = 63 and, when asked, a wall at x = 4.
fn build(wall: bool) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
    move |world, registry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -2..2 {
            for cz in -2..2 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -24..24 {
            for z in -24..24 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        if wall {
            for y in 64..=66 {
                for z in -1..=1 {
                    world.set(4, y, z, stone).unwrap();
                }
            }
        }
    }
}

/// Ticks the baby's goals once and says whether it is following.
fn follows(m: &mut Mob, w: &MobWorld) -> bool {
    let mut goals = std::mem::take(&mut m.ai.goals);
    let mut test_level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let mut cx = Cx {
        w,
        level: &mut test_level.level(),
        events: &mut events,
    };
    goals.tick(m, &mut cx);
    let running = goals.is_running("BabyFollowAdult");
    m.ai.goals = goals;
    running
}

/// `HoglinAi.ADULT_FOLLOW_RANGE = UniformInt.of(5, 16)`:
/// `closerThan(adult, 17) && !closerThan(adult, 5)`.
#[test]
fn the_adult_follow_range_is_five_to_seventeen() {
    assert!(!in_adult_follow_range(4.999 * 4.999));
    assert!(in_adult_follow_range(5.0 * 5.0));
    assert!(in_adult_follow_range(16.999 * 16.999));
    assert!(!in_adult_follow_range(17.0 * 17.0));
    assert_eq!(ADULT_FOLLOW_SPEED, 0.6);
}

/// `BabyFollowAdult.create(5..16, 0.6F)` in the idle activity: the baby
/// walks at 0.6, refreshes the path when the adult moves more than 2
/// blocks (`MoveToTargetSink`) and stops once within 4 blocks of the adult.
#[test]
#[ignore = "daily"]
fn a_baby_hoglin_follows_at_speed_0_6_and_stops_within_four_blocks() {
    let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
    let adult = hoglin(2, Vec3::new(8.5, 64.0, 0.5), 0);
    let others = [seen(&adult)];
    let ran = with_built_test_world(&others, build(false), |w, _| {
        hoglin_sense(&mut baby, w);
        assert_eq!(baby.extra.piglin.adults, [2], "the adult is in sight");
        assert!(follows(&mut baby, w), "8 blocks away: follows");
        assert_eq!(baby.ai.nav.speed_modifier, 0.6);
        assert!(baby.ai.nav.is_in_progress(), "walks towards the adult");

        // The adult moves 5 blocks sideways while the walk is active: the
        // path is recomputed to its new block at the same speed.
        let moved = hoglin(2, Vec3::new(8.5, 64.0, 5.5), 0);
        let moved_others = [seen(&moved)];
        let mut w2 = w.clone();
        w2.others = &moved_others;
        assert!(follows(&mut baby, &w2), "still follows the moved adult");
        assert_eq!(baby.ai.nav.speed_modifier, 0.6);
        assert_eq!(
            baby.ai.nav.path.as_ref().map(|path| path.target),
            Some([8, 64, 5]),
            "the walk is recomputed to the adult's new block"
        );

        baby.position = Vec3::new(4.4, 64.0, 5.5);
        assert!(follows(&mut baby, &w2), "4.1 blocks away: still follows");
        baby.position = Vec3::new(4.5, 64.0, 5.5);
        assert!(!follows(&mut baby, &w2), "within 4 blocks: stops");
    });
    assert!(ran, "vanilla data is missing");
}

/// `AdultSensor`'s `NEAREST_VISIBLE_ADULT`: only the nearest visible adult
/// is considered, so a close adult keeps a farther one from starting a
/// follow, and the lower bound of 5 blocks is inclusive.
#[test]
#[ignore = "daily"]
fn a_baby_hoglin_follows_only_the_nearest_adult_at_five_blocks_or_more() {
    let close = hoglin(2, Vec3::new(4.5, 64.0, 0.5), 0);
    let far = hoglin(3, Vec3::new(8.5, 64.0, 0.5), 0);
    let at_five = hoglin(4, Vec3::new(5.5, 64.0, 0.5), 0);

    let only_close = [seen(&close)];
    let only_far = [seen(&far)];
    let both = [seen(&close), seen(&far)];
    let at_lower_bound = [seen(&at_five)];

    assert!(
        with_built_test_world(&only_close, build(false), |w, _| {
            let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            assert_eq!(baby.extra.piglin.adults, [2]);
            assert!(!follows(&mut baby, w), "4 blocks away: too close");
        }),
        "vanilla data is missing"
    );
    assert!(
        with_built_test_world(&only_far, build(false), |w, _| {
            let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            assert_eq!(baby.extra.piglin.adults, [3]);
            assert!(follows(&mut baby, w), "8 blocks away: follows");
        }),
        "vanilla data is missing"
    );
    assert!(
        with_built_test_world(&both, build(false), |w, _| {
            let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            assert_eq!(
                baby.extra.piglin.adults,
                [2, 3],
                "nearest visible adult first"
            );
            assert!(
                !follows(&mut baby, w),
                "the nearer adult at 4 blocks is the one followed"
            );
        }),
        "vanilla data is missing"
    );
    assert!(
        with_built_test_world(&at_lower_bound, build(false), |w, _| {
            let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            assert_eq!(baby.extra.piglin.adults, [4]);
            assert!(follows(&mut baby, w), "5 blocks away: follows");
        }),
        "vanilla data is missing"
    );
}

/// `BabyFollowAdult` is an idle-activity behaviour for babies of the same
/// kind, and `AdultSensor` requires sight: a wall hides the adult, and a
/// baby in the fight or retreat activity does not follow.
#[test]
#[ignore = "daily"]
fn a_wall_or_another_activity_keeps_a_baby_hoglin_from_following() {
    let adult = hoglin(2, Vec3::new(8.5, 64.0, 0.5), 0);
    let others = [seen(&adult)];

    assert!(
        with_built_test_world(&others, build(true), |w, _| {
            let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            assert!(
                baby.extra.piglin.adults.is_empty(),
                "the wall hides the adult from the sensor"
            );
            assert!(!follows(&mut baby, w));
        }),
        "vanilla data is missing"
    );
    assert!(
        with_built_test_world(&others, build(false), |w, _| {
            let mut baby = hoglin(1, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            baby.extra.piglin.activity = Activity::Fight;
            assert!(!follows(&mut baby, w), "not in the fight activity");

            let mut baby = hoglin(3, Vec3::new(0.5, 64.0, 0.5), -24000);
            hoglin_sense(&mut baby, w);
            baby.extra.piglin.activity = Activity::Avoid;
            assert!(!follows(&mut baby, w), "not in the retreat activity");

            let mut grown = hoglin(4, Vec3::new(0.5, 64.0, 0.5), 0);
            hoglin_sense(&mut grown, w);
            assert_eq!(grown.extra.piglin.adults, [2]);
            assert!(!follows(&mut grown, w), "only babies follow");
        }),
        "vanilla data is missing"
    );
}
