use super::*;
use crate::health::TestLevel;
use crate::mobs::world::with_test_world;

fn with_hurt_zombie<const N: usize>(
    others: [(u32, f64); N],
    red_team: [u32; 2],
    check: impl FnOnce(&mut HurtByTarget, &mut Mob, &mut Cx<'_, '_, '_>),
) {
    assert!(
        with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let seen = others.map(|(id, x)| {
                Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0)
                    .seen(None, &crate::items::Items::empty())
            });
            let mut board = crate::scoreboard::Scoreboard::default();
            board.add_team("red");
            let red = board.teams.iter().find(|team| team.name == "red");
            let mut w = w.clone();
            w.others = &seen;
            w.teams = Arc::new(crate::mobs::Teams {
                player: None,
                mobs: red_team
                    .into_iter()
                    .filter_map(|id| Some((id, red?)))
                    .collect(),
            });
            let mut victim = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            victim.ai.last_hurt_by = Some(Who::Mob(2));
            victim.ai.last_hurt_by_time = 5;
            let mut goal = HurtByTarget::new().alert();
            let mut level = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &w,
                level: &mut level.level(),
                events: &mut events,
            };
            check(&mut goal, &mut victim, &mut cx);
        }),
        "vanilla data is missing"
    );
}

/// `HurtByTargetGoal.canUse` refuses an attacker on the victim's scoreboard team before
/// `alertOthers`, so a team mate's hit neither starts retaliation nor wakes nearby allies.
#[test]
#[ignore = "daily"]
fn a_hurt_mob_does_not_retaliate_against_a_scoreboard_ally_or_alert_others() {
    with_hurt_zombie([(2, 2.5), (3, 3.5)], [1, 2], |goal, victim, cx| {
        assert!(!goal.can_use(victim, cx));
        assert_eq!(victim.ai.target, None);
        assert!(cx.events.is_empty());
    });
}

/// `HurtByTargetGoal.alertOthers` skips recipients allied with the attacker, while
/// an unaffiliated recipient still receives the attacker's target.
#[test]
#[ignore = "daily"]
fn alert_others_skips_the_attackers_scoreboard_allies() {
    with_hurt_zombie(
        [(2, 2.5), (3, 3.5), (4, 4.5)],
        [2, 3],
        |goal, victim, cx| {
            assert!(goal.can_use(victim, cx));
            goal.start(victim, cx);
            let alerted: Vec<_> = cx
                .events
                .iter()
                .filter_map(|event| match event {
                    MobEvent::SetTarget {
                        mob,
                        target: Who::Mob(2),
                        ..
                    } => Some(*mob),
                    _ => None,
                })
                .collect();
            assert_eq!(alerted, [4]);
        },
    );
}
