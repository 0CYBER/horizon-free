//! `Fox.FoxMeleeAttackGoal.checkAndPerformAttack`'s bite: `Fox.this.playSound(FOX_BITE, 1.0F, 1.0F)`,
//! the `Entity.playSound(sound, volume, pitch)` that `Entity.isSilent` mutes. It is the plain
//! `playSound`, not `Mob.playSound(event)` with `getVoicePitch`, so it draws no random and is
//! heard at pitch 1.
use super::*;
use crate::mobs::{
    goals::GoalSelector,
    world::{test_player, with_test_world},
};
use std::sync::Arc;

/// The `entity.fox.bite` sounds one tick of the fox's melee goal plays, as (position, volume,
/// pitch); `None` without the prepared vanilla data.
fn bite_sounds(silent: bool) -> Option<Vec<([f64; 3], f32, f32)>> {
    let mut out = None;
    let ran = with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:fox"].clone());
        let at = Vec3::new(0.5, 64.0, 0.5);
        let mut m = Mob::new(1, kind, at, 0.0);
        m.silent = silent;
        m.ai.target = Some(Who::Player);
        let mut world = w.clone();
        world.player = Some(test_player(at));
        let mut goals = GoalSelector::default();
        goals.add(1, MeleeAttack::new(1.2, true).bite("entity.fox.bite"));
        let mut fixture = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        goals.tick(
            &mut m,
            &mut Cx {
                w: &world,
                level: &mut fixture.level(),
                events: &mut events,
            },
        );
        out = Some(
            events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::Sound(name, at, volume, pitch) if *name == "entity.fox.bite" => {
                        Some((*at, *volume, *pitch))
                    }
                    _ => None,
                })
                .collect(),
        );
    });
    ran.then_some(out).flatten()
}

/// A fox's bite is `playSound(FOX_BITE, 1.0F, 1.0F)` through `Entity.playSound`, which
/// `isSilent` mutes, so a `Silent` fox bites in silence; the sound of the others sits at the
/// fox's feet, at volume 1 and pitch 1.
#[test]
fn a_silent_fox_bites_in_silence() {
    let Some(silent) = bite_sounds(true) else {
        return;
    };
    assert!(
        silent.is_empty(),
        "a Silent fox plays no bite sound: {silent:?}"
    );
    let heard = bite_sounds(false).expect("the vanilla data ran for the silent fox too");
    assert_eq!(
        heard,
        vec![([0.5, 64.0, 0.5], 1.0, 1.0)],
        "one bite at the fox's feet, volume 1, pitch 1"
    );
}

/// `Fox.FoxMeleeAttackGoal.checkAndPerformAttack` hurts the target and plays `FOX_BITE`
/// without calling `mob.swing(...)`, whereas base `MeleeAttackGoal.checkAndPerformAttack`
/// still swings.
#[test]
fn fox_melee_bite_does_not_swing_while_other_mobs_swing() {
    let mut out = None;
    let ran = with_test_world(&[], |w, types| {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let mut world = w.clone();
        world.player = Some(test_player(at));

        let fox_kind = Arc::new(types.types["minecraft:fox"].clone());
        let mut fox = Mob::new(1, fox_kind, at, 0.0);
        fox.ai.target = Some(Who::Player);
        let mut fox_goals = GoalSelector::default();
        fox_goals.add(1, MeleeAttack::new(1.2, true).bite("entity.fox.bite"));
        let mut fox_fixture = crate::health::TestLevel::new(0);
        let mut fox_events = Vec::new();
        fox_goals.tick(
            &mut fox,
            &mut Cx {
                w: &world,
                level: &mut fox_fixture.level(),
                events: &mut fox_events,
            },
        );
        let fox_hit = fox_events
            .iter()
            .any(|e| matches!(e, MobEvent::AttackPlayer(..)));
        let fox_bit = fox_events
            .iter()
            .any(|e| matches!(e, MobEvent::Sound("entity.fox.bite", ..)));

        let zombie_kind = Arc::new(types.types["minecraft:zombie"].clone());
        let mut zombie = Mob::new(2, zombie_kind, at, 0.0);
        zombie.ai.target = Some(Who::Player);
        let mut zombie_goals = GoalSelector::default();
        zombie_goals.add(1, MeleeAttack::new(1.0, true));
        let mut zombie_fixture = crate::health::TestLevel::new(0);
        let mut zombie_events = Vec::new();
        zombie_goals.tick(
            &mut zombie,
            &mut Cx {
                w: &world,
                level: &mut zombie_fixture.level(),
                events: &mut zombie_events,
            },
        );
        let zombie_hit = zombie_events
            .iter()
            .any(|e| matches!(e, MobEvent::AttackPlayer(..)));

        out = Some((
            fox_hit,
            fox_bit,
            fox.ai.swinging,
            zombie_hit,
            zombie.ai.swinging,
        ));
    });
    if !ran {
        return;
    }
    assert_eq!(
        out,
        Some((true, true, false, true, true)),
        "fox hurts and plays bite sound without swinging; zombie still hurts and swings"
    );
}
