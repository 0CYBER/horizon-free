use super::*;
use crate::mobs::world::with_test_world;
use std::sync::Arc;

/// `NonTameRandomTargetGoal.canContinueToUse` re-tests the subclass
/// selector: a baby turtle (`Turtle.BABY_ON_LAND_SELECTOR`) that enters
/// water is no longer a valid target.
#[test]
#[ignore = "daily"]
fn a_non_tame_target_stops_when_the_baby_turtle_enters_water() {
    let mut kinds = None;
    if !with_test_world(&[], |_, types| {
        kinds = Some((
            Arc::new(types.types["minecraft:cat"].clone()),
            Arc::new(types.types["minecraft:turtle"].clone()),
        ));
    }) {
        return;
    }
    let Some((cat, turtle)) = kinds else { return };
    let mut turtle = Mob::new(2, turtle, Vec3::new(2.5, 64.0, 0.5), 0.0);
    turtle.extra.age = -24000;
    let mut m = Mob::new(1, cat, Vec3::new(0.5, 64.0, 0.5), 0.0);
    m.ai.goals.add(
        1,
        NonTameTarget::new(
            NearestTarget::new(Prey::Filter(baby_turtle_on_land), false).interval(0),
        ),
    );
    let tick = |m: &mut Mob, w: &MobWorld| {
        let mut lr = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut lr.level(),
            events: &mut events,
        };
        let mut goals = std::mem::take(&mut m.ai.goals);
        goals.tick(m, &mut cx);
        let running = goals.is_running("NonTameRandomTargetGoal");
        m.ai.goals = goals;
        running
    };
    let land = [turtle.seen(None, &crate::items::Items::empty())];
    let mut started = None;
    if !with_test_world(&land, |w, _| started = Some(tick(&mut m, w))) {
        return;
    }
    turtle.fluids.in_water = true;
    let water = [turtle.seen(None, &crate::items::Items::empty())];
    let mut stopped = None;
    if !with_test_world(&water, |w, _| stopped = Some(!tick(&mut m, w))) {
        return;
    }
    assert_eq!(
        (started, stopped),
        (Some(true), Some(true)),
        "a baby turtle on land is hunted and one in water is not"
    );
}
