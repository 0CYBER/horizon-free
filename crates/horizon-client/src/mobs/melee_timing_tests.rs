//! `MeleeAttack::timed`: the blow of a mod's `AnimationAttackGoal(.., attackDelay,
//! attackTick)` lands on the tick the swing's counter equals `attackTick`.
use super::*;
use crate::mobs::MobEvent;
use crate::mobs::world::{test_player, with_built_test_world};
use std::sync::Arc;

fn timing(delay: i32, hit_tick: i32) -> MeleeTiming {
    MeleeTiming {
        delay,
        hit_tick,
        reach_sqr: 4.0,
    }
}

/// The ticks (0 based) on which `step` deals the blow with the target in reach throughout.
fn hits(t: MeleeTiming, ticks: i32) -> Vec<i32> {
    let (mut counter, mut timeout) = (0, 0);
    (0..ticks)
        .filter(|_| t.step(&mut counter, &mut timeout, true))
        .collect()
}

#[test]
fn the_blow_lands_hit_tick_ticks_into_each_swing() {
    // bison: attackDelay 16, attackTick 5. The counter is 1 on the first
    // tick, so the blow is tick 4 (0 based); the swing ends when the counter
    // reaches 16 (tick 14) and the next swing's counter 1 is tick 15.
    assert_eq!(hits(timing(16, 5), 50), vec![4, 19, 34, 49]);
    // red wolf: 40 / 4
    assert_eq!(hits(timing(40, 4), 90), vec![3, 42, 81]);
}

#[test]
fn a_hit_tick_at_or_past_the_delay_never_hits() {
    // pelican: `(int) (turkey_attack + 2)` = 3, attackTick 8
    assert!(hits(timing(3, 8), 100).is_empty());
    assert!(hits(timing(8, 8), 100).is_empty());
    assert_eq!(hits(timing(8, 7), 20), vec![6, 13]);
}

#[test]
fn the_counter_runs_on_without_the_target_but_hits_only_in_reach() {
    let t = timing(16, 5);
    let (mut counter, mut timeout) = (0, 0);
    assert!(!t.step(&mut counter, &mut timeout, true));
    assert_eq!(counter, 2);
    // the target steps out of reach for three ticks and is back when the counter is 5: the blow lands then
    for _ in 0..3 {
        assert!(!t.step(&mut counter, &mut timeout, false));
    }
    assert_eq!((counter, timeout), (5, 3));
    assert!(t.step(&mut counter, &mut timeout, true));
    assert_eq!(timeout, 0);
    // out of reach through the hit tick: the swing passes without a blow
    let (mut counter, mut timeout) = (0, 0);
    assert!(!t.step(&mut counter, &mut timeout, true));
    for _ in 0..4 {
        assert!(!t.step(&mut counter, &mut timeout, false));
    }
    assert_eq!((counter, timeout), (6, 4));
    assert!(!t.step(&mut counter, &mut timeout, true));
    // idle and out of reach: nothing starts
    let (mut counter, mut timeout) = (0, 0);
    assert!(!t.step(&mut counter, &mut timeout, false));
    assert_eq!((counter, timeout), (0, 1));
}

/// The AI ticks at which a mob running only a timed goal hurts a player in its reach.
fn goal_hits(t: MeleeTiming, ticks: i32) -> Option<Vec<i32>> {
    let mut out = None;
    let ran = with_built_test_world(
        &[],
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -1..1 {
                for cz in -1..1 {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            for x in -4..5 {
                for z in -4..5 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(1.5, 64.0, 0.5)));
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:zombie"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            crate::mobs::ai::register(&mut m);
            m.persistent = true;
            m.ai.goals.clear();
            m.ai.goals.add(1, MeleeAttack::new(1.0, true).timed(t));
            m.ai.target = Some(Who::Player);
            let mut test_level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut hits = Vec::new();
            for tick in 0..ticks {
                events.clear();
                crate::mobs::ai::tick(&mut m, &w, &mut test_level.level(), &mut events);
                if events
                    .iter()
                    .any(|e| matches!(e, MobEvent::AttackPlayer(..)))
                {
                    hits.push(tick);
                }
            }
            out = Some(hits);
        },
    );
    ran.then_some(out).flatten()
}

#[test]
fn the_goal_hurts_a_player_on_the_hit_tick_of_each_swing() {
    let Some(h) = goal_hits(timing(10, 4), 60) else {
        return;
    };
    assert!(h.len() >= 4, "the goal should keep striking: {h:?}");
    let gaps: Vec<i32> = h.windows(2).map(|p| p[1] - p[0]).collect();
    // The counter runs 1..delay and goes back to 0 on reaching `delay`, so a swing is `delay - 1`
    // ticks of the goal, as the original `AnimationAttackGoal` counts.
    assert_eq!(
        gaps,
        vec![9; h.len() - 1],
        "one blow per swing of delay 10: {h:?}"
    );
}

#[test]
fn a_timed_goal_never_hits_when_the_hit_tick_is_past_the_delay() {
    let Some(h) = goal_hits(timing(3, 8), 60) else {
        return;
    };
    assert!(h.is_empty(), "{h:?}");
}

#[test]
fn a_swing_of_one_tick_never_hits() {
    let Some(h) = goal_hits(timing(1, 1), 30) else {
        return;
    };
    assert!(h.is_empty(), "hit_tick >= delay never hits: {h:?}");
    // delay 2 with hit_tick 1 stays valid: one blow per swing.
    let Some(h) = goal_hits(timing(2, 1), 30) else {
        return;
    };
    assert!(
        !h.is_empty(),
        "a 2 tick swing hitting on its first tick: {h:?}"
    );
}
