use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::with_test_world;
use std::sync::Arc;

fn mob(species: Species) -> Mob {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = species;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}
fn sounds(events: &[MobEvent]) -> Vec<&'static str> {
    events
        .iter()
        .filter_map(|e| match e {
            MobEvent::Sound(sound, ..) => Some(*sound),
            _ => None,
        })
        .collect()
}

/// `PiglinBruteAi.updateActivity`: a brute with an attack target enters
/// the fight activity and growls `entity.piglin_brute.angry`, losing the
/// target is silent, and a piglin keeps `entity.piglin.angry`.
#[test]
fn a_brute_with_a_target_selects_the_fight_activity() {
    let mut brute = mob(Species::PiglinBrute);
    brute.ai.target = Some(Who::Player);
    assert_eq!(activity(&brute), Activity::Fight);
}

/// The growl itself, with the activity switch.
#[test]
#[ignore = "daily"]
fn a_brute_names_the_brute_growl() {
    let mut brute = mob(Species::PiglinBrute);
    brute.ai.target = Some(Who::Player);
    // The switch itself takes a level; it runs where the vanilla data is.
    assert!(
        with_test_world(&[], |w, _| {
            let mut events = Vec::new();
            update_activity(&mut brute, w, &mut events);
            assert_eq!(sounds(&events), ["entity.piglin_brute.angry"]);
            brute.ai.target = None;
            let mut events = Vec::new();
            update_activity(&mut brute, w, &mut events);
            assert!(sounds(&events).is_empty());
            let mut piglin = mob(Species::Piglin);
            piglin.ai.target = Some(Who::Player);
            let mut events = Vec::new();
            update_activity(&mut piglin, w, &mut events);
            assert_eq!(sounds(&events), ["entity.piglin.angry"]);
        }),
        "vanilla data is missing"
    );
}

/// `PiglinAi.updateActivity`'s
/// `setAggressive(brain.hasMemoryValue(ATTACK_TARGET))`, written every
/// tick whatever the activity: an admiring piglin (the Admire activity
/// stands ahead of Fight) with a target is aggressive and loses it with
/// the target, and a brute and a hoglin sync the same way
/// (`PiglinBruteAi.updateActivity`, `HoglinAi.updateActivity`).
#[test]
#[ignore = "daily"]
fn update_activity_syncs_aggressive_from_the_attack_target() {
    assert!(
        with_test_world(&[], |w, _| {
            let mut piglin = mob(Species::Piglin);
            piglin.extra.piglin.seen_admire = 10;
            piglin.ai.target = Some(Who::Player);
            update_activity(&mut piglin, w, &mut Vec::new());
            assert_eq!(activity(&piglin), Activity::Admire);
            assert!(piglin.ai.aggressive, "admiring with a target");
            piglin.ai.target = None;
            update_activity(&mut piglin, w, &mut Vec::new());
            assert!(!piglin.ai.aggressive, "admiring without a target");
            let mut hoglin = mob(Species::Hoglin);
            hoglin.ai.target = Some(Who::Player);
            update_activity(&mut hoglin, w, &mut Vec::new());
            assert!(hoglin.ai.aggressive, "a hoglin with a target");
            let mut brute = mob(Species::PiglinBrute);
            brute.ai.target = Some(Who::Player);
            update_activity(&mut brute, w, &mut Vec::new());
            assert!(brute.ai.aggressive, "a brute with a target");
            brute.ai.target = None;
            update_activity(&mut brute, w, &mut Vec::new());
            assert!(!brute.ai.aggressive, "a brute without a target");
        }),
        "vanilla data is missing"
    );
}

/// `PiglinBruteAi.maybePlayActivitySound`: the level random is drawn on
/// every tick, fighting or not, and a hit only sounds in a fight.
#[test]
fn the_growl_roll_draws_every_tick_and_only_sounds_in_a_fight() {
    let mut brute = mob(Species::PiglinBrute);
    let mut lr = crate::mobs::world::level_random(7);
    let mut control = LegacyRandom::new(7);
    let mut events = Vec::new();
    let mut growls = 0;
    for tick in 0..2000 {
        let fight = tick % 2 == 0;
        brute.extra.piglin.activity = if fight {
            Activity::Fight
        } else {
            Activity::Idle
        };
        // The same draw on a stream of its own says when the roll hit.
        let hit = control.next_float() < 0.0125;
        maybe_play_brute_sound(&mut brute, &mut lr, &mut events);
        if hit && fight {
            growls += 1;
        }
        assert_eq!(sounds(&events).len(), growls, "tick {tick}");
    }
    assert!(growls > 0, "the roll never hit");
}
