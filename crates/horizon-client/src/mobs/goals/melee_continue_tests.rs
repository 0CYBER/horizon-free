use super::*;
use crate::mobs::world::{test_player, with_test_world};

/// Tick one `<MeleeAttack>` goal through the real selector.
fn tick(goals: &mut GoalSelector, m: &mut Mob, world: &MobWorld) {
    let mut fixture = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let mut cx = Cx {
        w: world,
        level: &mut fixture.level(),
        events: &mut events,
    };
    goals.tick(m, &mut cx);
}

/// `MeleeAttackGoal.canContinueToUse`'s follow branch refuses a target
/// outside the mob's home (`isWithinHome(target.blockPosition())`).
#[test]
#[ignore = "daily"]
fn a_chase_stops_outside_the_mobs_home() {
    let mut outcomes = None;
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.ai.home = Some(([0, 64, 0], 8));
        m.ai.target = Some(Who::Player);
        let mut world = w.clone();
        world.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
        let mut goals = GoalSelector::default();
        goals.add(1, MeleeAttack::new(1.0, true));
        tick(&mut goals, &mut m, &world);
        let started = goals.is_running("MeleeAttack");
        world.player.as_mut().unwrap().position = Vec3::new(100.5, 64.0, 0.5);
        tick(&mut goals, &mut m, &world);
        outcomes = Some((started, goals.is_running("MeleeAttack")));
    });
    if !ran {
        return;
    }
    assert_eq!(
        outcomes,
        Some((true, false)),
        "the chase starts at home and stops when the target leaves its radius"
    );
}

/// The same branch refuses a spectator (`!(player.isSpectator() || player.isCreative())`).
#[test]
#[ignore = "daily"]
fn a_chase_stops_when_the_target_is_a_spectator() {
    let mut outcomes = None;
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.ai.target = Some(Who::Player);
        let mut world = w.clone();
        world.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
        let mut goals = GoalSelector::default();
        goals.add(1, MeleeAttack::new(1.0, true));
        tick(&mut goals, &mut m, &world);
        let started = goals.is_running("MeleeAttack");
        world.player.as_mut().unwrap().spectator = true;
        tick(&mut goals, &mut m, &world);
        outcomes = Some((started, goals.is_running("MeleeAttack")));
    });
    if !ran {
        return;
    }
    assert_eq!(
        outcomes,
        Some((true, false)),
        "a mob chases a survival player and stops when they become a spectator"
    );
}
