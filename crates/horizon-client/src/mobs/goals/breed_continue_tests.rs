use super::*;
use crate::mobs::world::with_test_world;

/// `BreedGoal.canContinueToUse` refuses a partner that is panicking. The
/// goal starts with a calm partner and must stop when the partner panics.
#[test]
#[ignore = "daily"]
fn a_breed_goal_stops_when_the_partner_panics() {
    let mut kind = None;
    if !with_test_world(&[], |_, types| {
        kind = Some(Arc::new(types.types["minecraft:cow"].clone()));
    }) {
        return;
    }
    let Some(kind) = kind else { return };
    let mut partner = Mob::new(2, kind.clone(), Vec3::new(2.5, 64.0, 0.5), 0.0);
    partner.extra.in_love = 600;
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    m.extra.in_love = 600;
    m.ai.goals.add(1, Breed::new(1.0));
    let mut started = None;
    let calm = [partner.seen(None, &crate::items::Items::empty())];
    if !with_test_world(&calm, |w, _| {
        let mut damage = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut damage.level(),
            events: &mut events,
        };
        let mut goals = std::mem::take(&mut m.ai.goals);
        goals.tick(&mut m, &mut cx);
        started = Some(goals.is_running("Breed"));
        m.ai.goals = goals;
    }) {
        return;
    }
    partner.ai.panicking = true;
    let panicking = [partner.seen(None, &crate::items::Items::empty())];
    let mut stopped = None;
    if !with_test_world(&panicking, |w, _| {
        let mut damage = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut damage.level(),
            events: &mut events,
        };
        let mut goals = std::mem::take(&mut m.ai.goals);
        goals.tick(&mut m, &mut cx);
        stopped = Some(!goals.is_running("Breed"));
        m.ai.goals = goals;
    }) {
        return;
    }
    assert_eq!(
        (started, stopped),
        (Some(true), Some(true)),
        "the breed goal starts for a calm partner and stops when it panics"
    );
}

/// `HoglinAi.wasHurtBy` / `setAttackTarget` erase `BREED_TARGET`: a
/// running hoglin breed walk cannot continue at the erasure even though
/// the hoglin (and its partner) stay in love. (The goal runner may start
/// the walk again once the hoglin is idle again, as `AnimalMakeLove`
/// does in vanilla; what the erasure guarantees is the stop.)
#[test]
#[ignore = "daily"]
fn a_hoglin_breed_goal_stops_when_its_breed_target_is_erased() {
    let mut kind = None;
    if !with_test_world(&[], |_, types| {
        kind = Some(Arc::new(types.types["minecraft:hoglin"].clone()));
    }) {
        return;
    }
    let Some(kind) = kind else { return };
    let mut partner = Mob::new(2, kind.clone(), Vec3::new(2.5, 64.0, 0.5), 0.0);
    partner.extra.in_love = 600;
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    m.extra.in_love = 600;
    let seen = [partner.seen(None, &crate::items::Items::empty())];
    let mut continued = None;
    if !with_test_world(&seen, |w, _| {
        let mut damage = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut damage.level(),
            events: &mut events,
        };
        let mut goal = Breed {
            speed: 1.0,
            partner: Some(2),
            love_time: 0,
        };
        goal.start(&mut m, &mut cx);
        let walking = goal.can_continue(&mut m, &mut cx);
        crate::mobs::piglin::forget_breed_target(&mut m);
        let erased = goal.can_continue(&mut m, &mut cx);
        goal.stop(&mut m, &mut cx);
        continued = Some((walking, erased));
    }) {
        return;
    }
    assert_eq!(
        continued,
        Some((true, false)),
        "the walk continues while its breed target stands and stops at the erasure"
    );
    assert_eq!(m.extra.in_love, 600, "the love timer survives the erasure");
    assert_eq!(m.extra.piglin.breed_target, None);
}
