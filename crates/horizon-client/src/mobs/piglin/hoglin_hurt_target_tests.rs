use super::*;
use crate::mobs::world::{test_player, with_built_test_world};
use std::sync::Arc;

/// An adult hoglin at the origin and the test player east of it, with
/// the player's knockback resistance set; `f` reads the events of one
/// `hoglin_hurt_target` blow on the player.
fn blow_on_player(
    resistance: f64,
    gear: Option<super::super::gear::Gear>,
    f: impl FnOnce(&mut Mob, &[MobEvent]),
) {
    let ran = with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let mut w = w.clone();
            let mut player = test_player(Vec3::new(2.5, 0.0, 0.5));
            player.knockback_resistance = resistance;
            w.player = Some(player);
            let mut kind = types.types["minecraft:hoglin"].clone();
            // The type's base attack knockback is not the attribute's: the
            // throw reads the attribute (`attrs`), set here apart from it.
            kind.attack_knockback = 0.0;
            let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 0.0, 0.5), 0.0);
            m.extra.age = 0;
            m.attrs.attack_knockback = 1.0;
            m.attrs.attack_damage = 4.0;
            m.extra.piglin.adults = vec![77];
            m.extra.gear = gear.map(Box::new);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &w,
                level: &mut level.level(),
                events: &mut events,
            };
            hoglin_hurt_target(&mut m, Who::Player, &mut cx);
            f(&mut m, &events);
        },
    );
    assert!(ran, "vanilla data is missing");
}
fn pushed(events: &[MobEvent]) -> Option<[f64; 3]> {
    events.iter().find_map(|e| match e {
        MobEvent::Push { velocity, .. } => Some(*velocity),
        MobEvent::ForPlayer { event, .. } => match &**event {
            MobEvent::Push { velocity, .. } => Some(*velocity),
            _ => None,
        },
        _ => None,
    })
}
/// `HoglinBase.throwTarget`: the attack knockback attribute less the
/// target's knockback resistance, and no throw at all when the
/// resistance uses the whole of it up.
#[test]
#[ignore = "daily"]
fn a_throw_is_scaled_by_the_players_knockback_resistance() {
    blow_on_player(1.0, None, |_, events| {
        assert!(
            pushed(events).is_none(),
            "resistance 1 uses attack knockback 1 up: no throw {events:?}"
        );
    });
    // Power 1 - 0.6 = 0.4: the horizontal shove is the power scaled by
    // 0.2..0.7, the rise by at most half the power.
    blow_on_player(0.6, None, |_, events| {
        let v = pushed(events).expect("a throw remains");
        let horizontal = (v[0] * v[0] + v[2] * v[2]).sqrt();
        assert!(
            (0.08..=0.28).contains(&horizontal),
            "horizontal shove {horizontal} outside 0.4 * (0.2..=0.7)"
        );
        assert!(
            (0.0..=0.2).contains(&v[1]),
            "rise {} outside 0.4 * 0.5",
            v[1]
        );
    });
}
/// `HoglinBase.hurtAndThrowTarget`'s post-attack effects run when the
/// hit lands, before the throw: a Fire Aspect weapon ignites the
/// player victim for 4 seconds a level.
#[test]
#[ignore = "daily"]
fn a_hit_player_burns_with_the_hoglins_fire_aspect() {
    let mut gear = super::super::gear::Gear::default();
    gear.slots[super::super::gear::MAIN].push((Arc::from("minecraft:fire_aspect"), 2));
    blow_on_player(0.0, Some(gear), |_, events| {
        let ignite = |e: &MobEvent| match e {
            MobEvent::IgniteIfHit(Who::Player, seconds) => Some(*seconds),
            MobEvent::ForPlayer { event, .. } => match &**event {
                MobEvent::IgniteIfHit(Who::Player, seconds) => Some(*seconds),
                _ => None,
            },
            _ => None,
        };
        assert_eq!(
            events.iter().find_map(ignite),
            Some(8),
            "Fire Aspect II ignites for 8 seconds: {events:?}"
        );
        let attack_at = events
            .iter()
            .position(|e| matches!(e, MobEvent::AttackPlayer(..)))
            .expect("the attack itself");
        let ignite_at = events.iter().position(|e| ignite(e).is_some()).unwrap();
        assert!(
            attack_at < ignite_at,
            "the ignite follows the attack that sets hit_landed"
        );
    });
}
/// `HoglinAi.onHitTarget`'s other branch: a hit that is no piglin
/// retreat (`piglinsOutnumberHoglins`) broadcasts the attack target to
/// the visible adult hoglins.
#[test]
#[ignore = "daily"]
fn a_hit_broadcasts_the_target_to_the_adult_hoglins() {
    blow_on_player(0.0, None, |_, events| {
        assert!(
            events.iter().any(|e| matches!(
                e,
                MobEvent::HoglinAttackTarget {
                    mob: 77,
                    target: Who::Player,
                    ..
                }
            )),
            "the neighbour hoglin is told of the player victim: {events:?}"
        );
    });
}
/// `Hoglin.doHurtTarget`: `makeSound(HOGLIN_ATTACK)` before the blow, at its
/// feet with the voice's pitch.
#[test]
#[ignore = "daily"]
fn a_hoglins_attack_is_heard_at_its_feet_before_the_blow() {
    blow_on_player(0.0, None, |_, events| {
        let attack_at = events
            .iter()
            .position(|e| matches!(e, MobEvent::AttackPlayer(..)))
            .expect("the attack itself");
        let heard: Vec<_> = events[..attack_at]
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound("entity.hoglin.attack", at, volume, pitch) => {
                    Some((*at, *volume, *pitch))
                }
                _ => None,
            })
            .collect();
        let [(at, volume, pitch)] = heard[..] else {
            panic!("one sound before the blow: {events:?}");
        };
        assert_eq!((at, volume), ([0.5, 0.0, 0.5], 1.0));
        assert!(pitch != 1.0 && (0.8..=1.2).contains(&pitch), "{pitch}");
    });
}
