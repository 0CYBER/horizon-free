use super::*;
use crate::mobs::world::{test_player, with_test_world};
use crate::mobs::{MobHooks, PlayerView, TargetChange};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Cancel(AtomicUsize);
impl MobHooks for Cancel {
    fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
        false
    }
    fn can_grief(&self, _: u32, rule: bool) -> bool {
        rule
    }
    fn grief_hooked(&self) -> bool {
        false
    }
    fn living_visibility(&self, _: &PlayerView, _: u32, v: f64) -> f64 {
        v
    }
    fn living_change_target(
        &self,
        _: &mut Mob,
        _: &MobWorld<'_>,
        brain: bool,
        target: Option<Who>,
    ) -> TargetChange {
        assert!(!brain);
        assert_eq!(target, Some(Who::Player));
        self.0.fetch_add(1, Ordering::Relaxed);
        TargetChange::Keep
    }
}

#[test]
#[ignore = "daily"]
fn nearest_target_goal_respects_cancellation() {
    assert!(
        with_test_world(&[], |world, types| {
            let hook = Cancel(AtomicUsize::new(0));
            let mut world = world.clone();
            world.player = Some(test_player(Vec3::new(1.5, 64.0, 0.5)));
            world.mob_hooks = Some(&hook);
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut mob = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut goal = NearestTarget::player(false);
            goal.found = Some(Who::Player);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut level.level(),
                events: &mut events,
            };
            goal.start(&mut mob, &mut cx);
            assert_eq!(mob.ai.target, None);
            assert_eq!(hook.0.load(Ordering::Relaxed), 1);
            mob.ai.target = Some(Who::Player);
            assert!(target_continue(
                &mut goal.target_goal,
                false,
                &mut mob,
                &mut cx
            ));
            assert_eq!(hook.0.load(Ordering::Relaxed), 2);
            assert_eq!(mob.ai.target, Some(Who::Player));
        }),
        "prepared entity resources are required"
    );
}
