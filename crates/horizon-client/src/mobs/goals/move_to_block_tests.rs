use super::MoveToBlock;

/// Every cell the walk tries lies in the box `may_find` asks the
/// palettes about, for the ranges the goals use and odd ones; and the
/// walk stops at the first cell it is given.
#[test]
fn the_walk_stays_in_its_bounds() {
    for range in [-1, 0, 1, 2, 8, 24] {
        for vertical_range in [-2, 0, 1, 2, 3, 6] {
            for vertical_start in [-3, -1, 0, 1, 2] {
                let goal = MoveToBlock {
                    range,
                    vertical_range,
                    vertical_start,
                    ..Default::default()
                };
                for base in [[0, 64, 0], [-17, -60, 31], [100, 319, -100]] {
                    let bounds = goal.walk_bounds(base);
                    let mut walked = 0;
                    let found = goal.walk(base, |p| {
                        walked += 1;
                        let (lo, hi) = bounds.expect("a walk with no bounds");
                        assert!((0..3).all(|a| lo[a] <= p[a] && p[a] <= hi[a]), "{p:?}");
                        false
                    });
                    assert_eq!(found, None);
                    assert_eq!(
                        walked > 0,
                        bounds.is_some(),
                        "{range} {vertical_range} {vertical_start}"
                    );
                }
            }
        }
    }
    let goal = MoveToBlock::new(1.0, 24, 2);
    assert_eq!(goal.walk([5, 64, 5], |_| true), Some([5, 63, 5]));
}

/// `MoveToBlockGoal.findNearestBlock`: a cell counts only when it is
/// within the mob's home (`isWithinHome`) and valid, so a mob with a
/// home (a leashed one) is never sent to a valid block outside its
/// radius, while a homeless mob still finds that same block.
#[test]
#[ignore = "daily"]
fn the_search_stays_within_the_mobs_home() {
    use crate::mobs::world::with_test_world;
    use crate::mobs::{Mob, sensor_scan_tests};
    use horizon_core::geometry::Vec3;
    assert!(
        with_test_world(&[], |w, _| {
            let kind = sensor_scan_tests::kind();
            let mob = |home: Option<([i32; 3], i32)>| {
                let mut m = Mob::new(1, kind.clone(), Vec3::new(20.5, 64.0, 0.5), 0.0);
                m.ai.home = home;
                m
            };
            // The only valid cell is the mob's own, 20 from the home centre.
            let own_cell = |_: &crate::mobs::MobWorld, p: [i32; 3]| p == [20, 63, 0];
            let mut goal = MoveToBlock::new(1.0, 24, 1);
            assert!(
                !goal.find_nearest(&mob(Some(([0, 64, 0], 6))), w, own_cell),
                "the valid cell outside the home radius is not taken"
            );
            let mut goal = MoveToBlock::new(1.0, 24, 1);
            assert!(
                goal.find_nearest(&mob(None), w, own_cell),
                "with no home the same cell is taken"
            );
            let mut goal = MoveToBlock::new(1.0, 24, 1);
            assert!(
                goal.find_nearest(&mob(Some(([0, 64, 0], 6))), w, |_, p| p == [5, 63, 0]),
                "a valid cell inside the home radius is taken"
            );
            assert_eq!(goal.block, [5, 63, 0]);
        }),
        "vanilla data is missing"
    );
}
