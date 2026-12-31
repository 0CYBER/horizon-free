use super::*;
use crate::mobs::world::{test_player, with_test_world};
use std::sync::Arc;

/// `CatTemptGoal` overrides `canUse` with `!cat.isTame()`, and inherits
/// `TemptGoal.canContinueToUse`, which calls `canUse()` again: taming the
/// cat mid-tempt ends the goal. Horizon's `CatTempt::can_continue` ran the
/// base tempt continue, which never asked whether the cat was tamed.
#[test]
#[ignore = "daily"]
fn a_tamed_cat_stops_being_tempted() {
    let mut outcomes = None;
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:cat"].clone());
        let food = kind.food.clone();
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        let mut world = w.clone();
        let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
        p.main_hand = Some("minecraft:cod".into());
        world.player = Some(p);
        m.ai.goals.add(
            4,
            CatTempt(super::super::goals::Tempt::new(0.6, food, true), None),
        );
        let mut fixture = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut fixture.level(),
            events: &mut events,
        };
        let mut goals = std::mem::take(&mut m.ai.goals);
        goals.tick(&mut m, &mut cx);
        let started = goals.is_running("CatTempt");
        m.extra.tame = true;
        goals.tick(&mut m, &mut cx);
        outcomes = Some((started, goals.is_running("CatTempt")));
        m.ai.goals = goals;
    });
    if !ran {
        return;
    }
    assert_eq!(
        outcomes,
        Some((true, false)),
        "a wild cat is tempted; once tamed the same goal must stop"
    );
}

/// `CatTemptGoal.canScare` asks whether the tempter (`this.player` of the
/// inner `TemptGoal`) is the picked player, not the tick's player: with A
/// selected and B holding the fish, a pick of B is not scared off when B
/// moves.
#[test]
#[ignore = "daily"]
fn a_cat_picked_tempter_is_not_scared_off_when_they_move() {
    use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
    let mut outcomes = None;
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:cat"].clone());
        let food = kind.food.clone();
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        let mut a = test_player(Vec3::new(1.5, 64.0, 0.5));
        a.uuid = [0, 0, 0, 1];
        let make = |b_x: f64| {
            let mut b = test_player(Vec3::new(b_x, 64.0, 0.5));
            b.uuid = [0, 0, 0, 2];
            b.main_hand = Some("minecraft:cod".into());
            PlayerSelection::new(
                vec![
                    TickPlayer {
                        entity_id: 100,
                        connection: None,
                        view: a.clone(),
                    },
                    TickPlayer {
                        entity_id: 200,
                        connection: Some(7),
                        view: b,
                    },
                ],
                Some(100),
            )
            .unwrap()
        };
        let first = make(3.5);
        let mut world = w.clone();
        world.player = Some(a.clone());
        world.player_identity = Some(([0, 0, 0, 1], 100));
        world.player_selection = Some(&first);
        let mut goal = CatTempt(
            super::super::goals::Tempt::new(0.6, food, true),
            Some([0, 0, 0, 2]),
        );
        let mut fixture = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut fixture.level(),
            events: &mut events,
        };
        assert!(goal.can_use(&mut m, &mut cx), "B tempts the cat");
        goal.start(&mut m, &mut cx);
        let second = make(4.5);
        let mut world2 = w.clone();
        world2.player = Some(a);
        world2.player_identity = Some(([0, 0, 0, 1], 100));
        world2.player_selection = Some(&second);
        let mut cx2 = Cx {
            w: &world2,
            level: &mut fixture.level(),
            events: &mut events,
        };
        outcomes = Some(goal.can_continue(&mut m, &mut cx2));
    });
    if !ran {
        return;
    }
    assert_eq!(
        outcomes,
        Some(true),
        "the picked tempter moving does not scare the cat off"
    );
}
