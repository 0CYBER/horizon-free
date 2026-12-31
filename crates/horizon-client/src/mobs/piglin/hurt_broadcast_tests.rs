use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::{test_player, with_test_world};
use std::sync::Arc;

fn mob(id: u32, species: Species, at: Vec3) -> Mob {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = species;
    Mob::new(id, kind, at, 0.0)
}

#[test]
fn hoglin_broadcast_selection_proposes_without_mutating() {
    let mut receiver = mob(1, Species::Hoglin, Vec3::ZERO);
    let near = Who::Mob(2);
    let far = Who::Mob(3);
    let position = |who, _current| match who {
        Who::Mob(2) => Some(Vec3::new(2.0, 0.0, 0.0)),
        Who::Mob(3) | Who::Player => Some(Vec3::new(4.0, 0.0, 0.0)),
        _ => None,
    };
    assert_eq!(receive_attack_target(&receiver, far, position), Some(far));
    assert_eq!(receiver.ai.target, None);
    receiver.extra.ints[0] = 1;
    assert_eq!(receive_attack_target(&receiver, near, position), None);
    receiver.extra.ints[0] = 0;
    receiver.ai.target = Some(near);
    // The nearest target is the current one: `setAttackTarget` on it
    // still erases `BREED_TARGET` at the game layer.
    assert_eq!(receive_attack_target(&receiver, far, position), Some(near));
    receiver.ai.target = Some(far);
    assert_eq!(receive_attack_target(&receiver, near, position), Some(near));
    assert_eq!(receiver.ai.target, Some(far));
    assert_eq!(
        receive_attack_target(&receiver, near, |_, _| position(near, false)),
        Some(near)
    );
    assert_eq!(
        receive_attack_target(&receiver, Who::Mob(4), position),
        None
    );
    receiver.ai.target = Some(Who::Mob(4));
    assert_eq!(receive_attack_target(&receiver, near, position), Some(near));
    receiver.ai.target = Some(Who::Player);
    assert_eq!(receive_attack_target(&receiver, near, position), Some(near));
    receiver.ai.target = Some(far);
    assert_eq!(
        receive_attack_target(&receiver, Who::Player, position),
        Some(Who::Player)
    );
}

/// `HoglinAi.findNearestValidAttackTarget` is empty while pacified or
/// breeding: a hoglin with a `BREED_TARGET` does not take a player.
#[test]
fn a_breeding_hoglin_seeks_no_player() {
    let mut m = mob(1, Species::Hoglin, Vec3::ZERO);
    assert!(hoglin_seeks_player(&m), "an adult at idle");
    m.extra.age = -24000;
    assert!(m.is_baby() && hoglin_seeks_player(&m), "a baby at idle");
    m.extra.age = 0;
    m.extra.piglin.breed_target = Some(2);
    assert!(!hoglin_seeks_player(&m), "breeding");
    m.extra.piglin.breed_target = None;
    m.extra.ints[0] = 1;
    assert!(!hoglin_seeks_player(&m), "pacified");
}

/// `PiglinBruteAi.wasHurtBy` is `PiglinAi.maybeRetaliate`, which calls the adult piglins
/// around it, the regular ones too (#7790).
#[test]
#[ignore = "daily"]
fn a_brute_hit_by_the_player_calls_the_piglins_around_it() {
    let mut events = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        brute.ai.last_hurt_by = Some(Who::Player);
        brute.ai.last_hurt_by_time = 5;
        let piglin = mob(2, Species::Piglin, Vec3::new(3.0, 64.0, 0.0));
        let others = [piglin.seen(None, &crate::items::Items::empty())];
        w.others = &others;
        // The sensor tick that stored `NEARBY_ADULT_PIGLINS`, before the hit.
        piglin_sense(&mut brute, &w);
        let mut lr = crate::mobs::world::level_random(1);
        before_goals(&mut brute, &w, &mut lr, &mut events);
    });
    if !ran {
        return;
    }
    assert!(
        events.iter().any(|e| matches!(
            e,
            MobEvent::PiglinAngerTarget {
                mob: 2,
                target: Who::Player,
                player: None,
            }
        )),
        "the piglin takes the player as its target: {events:?}"
    );
}

/// `PiglinAi.maybeRetaliate` under the `universal_anger` rule (#20657): a player's hit
/// on an adult piglin is `broadcastUniversalAnger` to every adult piglin and brute
/// around it (`NEARBY_ADULT_PIGLINS`), one already hunting a hoglin too, gold armour
/// or not, instead of calling the idle ones to the attacker.
#[test]
#[ignore = "daily"]
fn a_players_hit_under_universal_anger_angers_every_adult_piglin_around() {
    let mut events = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        w.universal_anger = true;
        let mut player = test_player(Vec3::new(2.0, 64.0, 0.0));
        player.gold_armor = true;
        w.player = Some(player);
        let mut hit = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        hit.ai.last_hurt_by = Some(Who::Player);
        hit.ai.last_hurt_by_time = 5;
        let idle = mob(2, Species::Piglin, Vec3::new(3.0, 64.0, 0.0));
        let mut hunting = mob(3, Species::Piglin, Vec3::new(0.0, 64.0, 3.0));
        hunting.ai.target = Some(Who::Mob(9));
        let brute = mob(4, Species::PiglinBrute, Vec3::new(-3.0, 64.0, 0.0));
        let items = crate::items::Items::empty();
        let others = [
            idle.seen(None, &items),
            hunting.seen(None, &items),
            brute.seen(None, &items),
        ];
        w.others = &others;
        // The sensor tick that stored `NEARBY_ADULT_PIGLINS`, before the hit.
        piglin_sense(&mut hit, &w);
        let mut lr = crate::mobs::world::level_random(1);
        before_goals(&mut hit, &w, &mut lr, &mut events);
    });
    if !ran {
        return;
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, MobEvent::PiglinAngerTarget { .. })),
        "no piglin is called to the attacker: {events:?}"
    );
    let angered: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            MobEvent::PiglinUniversalAnger {
                mob: 1, piglins, ..
            } => {
                let mut piglins = piglins.clone();
                piglins.sort_unstable();
                Some(piglins)
            }
            _ => None,
        })
        .collect();
    assert_eq!(angered, [vec![2, 3, 4]], "{events:?}");
}

/// `PiglinAi.broadcastAngerTarget` over `findNearbyAdultPiglins`: the
/// called piglins are the `NEAREST_LIVING_ENTITIES` list as last sensed,
/// not who is near the victim now — a piglin sensed at 3 blocks and
/// since moved to the far side, still within its own follow range of
/// the attacker (the player at x=2; follow range 16), is still called,
/// and one arrived since the sense is not. But `PiglinAi.setAngerTarget`
/// rechecks each recipient (`isEntityAttackableIgnoringLineOfSight`
/// from the recipient), so the same piglin moved beyond its follow
/// range of the attacker is not angered.
#[test]
#[ignore = "daily"]
fn an_anger_broadcast_calls_the_sensed_list_not_who_is_near_now() {
    let mut in_range_events = Vec::new();
    let mut beyond_events = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        let mut victim = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        victim.ai.last_hurt_by = Some(Who::Player);
        victim.ai.last_hurt_by_time = 5;
        let items = crate::items::Items::empty();
        // Sense tick: piglin 2 in follow range, piglin 3 not there yet.
        let sensed = mob(2, Species::Piglin, Vec3::new(3.0, 64.0, 0.0));
        let sensed_others = [sensed.seen(None, &items)];
        w.others = &sensed_others;
        piglin_sense(&mut victim, &w);
        assert_eq!(victim.extra.piglin.nearby_adults, [2]);
        let mut lr = crate::mobs::world::level_random(1);
        // Since the sense: piglin 2 moved across the victim to x=-10
        // (12 from the player, inside its follow range), piglin 3
        // arrived next door. A hit now calls the sensed piglin only.
        let moved = mob(2, Species::Piglin, Vec3::new(-10.0, 64.0, 0.0));
        let arrived = mob(3, Species::Piglin, Vec3::new(1.0, 64.0, 0.0));
        let now_others = [moved.seen(None, &items), arrived.seen(None, &items)];
        w.others = &now_others;
        before_goals(&mut victim, &w, &mut lr, &mut in_range_events);
        // A second hit with piglin 2 since moved to x=40 (38 from the
        // player, beyond its follow range): the recheck rejects it.
        victim.extra.piglin.hurt_seen = 0;
        let far = mob(2, Species::Piglin, Vec3::new(40.0, 64.0, 0.0));
        let far_others = [far.seen(None, &items)];
        w.others = &far_others;
        before_goals(&mut victim, &w, &mut lr, &mut beyond_events);
    });
    if !ran {
        return;
    }
    assert!(
        in_range_events.iter().any(|e| matches!(
            e,
            MobEvent::PiglinAngerTarget {
                mob: 2,
                target: Who::Player,
                player: None,
            }
        )),
        "the sensed piglin is called from across the victim: {in_range_events:?}"
    );
    assert!(
        !in_range_events
            .iter()
            .any(|e| matches!(e, MobEvent::PiglinAngerTarget { mob: 3, .. })),
        "the piglin that arrived after the sense is not called: {in_range_events:?}"
    );
    assert!(
        !beyond_events
            .iter()
            .any(|e| matches!(e, MobEvent::PiglinAngerTarget { mob: 2, .. })),
        "a sensed piglin beyond its follow range of the attacker is not angered: {beyond_events:?}"
    );
}

/// `PiglinAi.broadcastAngerTarget`'s `setAngerTargetIfCloserThanCurrent`:
/// a recipient already angry at a farther mob is re-angered at the nearer
/// attacker even though it holds a target, one angry at a nearer mob or
/// at the attacker itself is left, a tie goes to the attacker
/// (`getTargetNearestMe` keeps the first only when strictly nearer), and
/// one whose anger has run out is called again. A dead current still in
/// the level resolves (`getLivingEntityFromUUIDMemory` only asks
/// `instanceof LivingEntity`), so a nearer dead current stands and a
/// farther one does not.
#[test]
#[ignore = "daily"]
fn an_anger_broadcast_retargets_only_a_closer_attacker() {
    let mut events = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        let mut victim = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        victim.ai.last_hurt_by = Some(Who::Mob(9));
        victim.ai.last_hurt_by_time = 5;
        let items = crate::items::Items::empty();
        let recipient = |id: u32,
                         species: Species,
                         at: Vec3,
                         angry_at: Option<Who>,
                         anger: i32|
         -> crate::mobs::Seen {
            let mut m = mob(id, species, at);
            m.ai.target = angry_at;
            m.extra.piglin.angry_at = angry_at;
            m.extra.anger = anger;
            m.seen(None, &items)
        };
        let far = Some(Who::Mob(10));
        let others = [
            recipient(2, Species::Piglin, Vec3::new(4.0, 64.0, 0.0), None, 0),
            recipient(3, Species::Piglin, Vec3::new(4.0, 64.0, 0.0), far, 600),
            recipient(
                4,
                Species::Piglin,
                Vec3::new(6.0, 64.0, 0.0),
                Some(Who::Mob(11)),
                600,
            ),
            recipient(
                5,
                Species::Piglin,
                Vec3::new(4.0, 64.0, 0.0),
                Some(Who::Mob(9)),
                600,
            ),
            recipient(6, Species::Piglin, Vec3::new(4.0, 64.0, 0.0), far, 0),
            recipient(7, Species::PiglinBrute, Vec3::new(4.0, 64.0, 0.0), far, 600),
            recipient(
                8,
                Species::Piglin,
                Vec3::new(4.0, 64.0, 0.0),
                Some(Who::Mob(12)),
                600,
            ),
            // Angry at a dead mob still in the level (mob 14, at 4.5):
            // strictly nearer than the attacker, so it stands.
            recipient(
                13,
                Species::Piglin,
                Vec3::new(4.0, 64.0, 0.0),
                Some(Who::Mob(14)),
                600,
            ),
            // Angry at a dead mob farther than the attacker (mob 16):
            // the attacker is taken.
            recipient(
                15,
                Species::Piglin,
                Vec3::new(4.0, 64.0, 0.0),
                Some(Who::Mob(16)),
                600,
            ),
            mob(9, Species::Zombie, Vec3::new(3.0, 64.0, 0.0)).seen(None, &items),
            mob(10, Species::Zombie, Vec3::new(30.0, 64.0, 0.0)).seen(None, &items),
            mob(11, Species::Zombie, Vec3::new(5.0, 64.0, 0.0)).seen(None, &items),
            mob(12, Species::Zombie, Vec3::new(5.0, 64.0, 0.0)).seen(None, &items),
            {
                let mut dead = mob(14, Species::Zombie, Vec3::new(4.5, 64.0, 0.0));
                dead.health = 0.0;
                dead.seen(None, &items)
            },
            {
                let mut dead = mob(16, Species::Zombie, Vec3::new(30.0, 64.0, 0.0));
                dead.health = 0.0;
                dead.seen(None, &items)
            },
        ];
        w.others = &others;
        // The sensor tick that stored `NEARBY_ADULT_PIGLINS`, before the hit.
        piglin_sense(&mut victim, &w);
        let mut lr = crate::mobs::world::level_random(1);
        before_goals(&mut victim, &w, &mut lr, &mut events);
    });
    if !ran {
        return;
    }
    let mut called: Vec<u32> = events
        .iter()
        .filter_map(|e| match e {
            MobEvent::PiglinAngerTarget {
                mob,
                target: Who::Mob(9),
                ..
            } => Some(*mob),
            _ => None,
        })
        .collect();
    called.sort_unstable();
    assert_eq!(
        called,
        [2, 3, 6, 7, 8, 15],
        "only the target-less, the farther-angry (dead or alive), the \
         expired-anger and the tied recipients are re-angered at the \
         attacker; a nearer dead current stands: {events:?}"
    );
}

/// `PiglinAi.broadcastAngerTarget`'s hoglin rule, per recipient: with a
/// hoglin attacker, a piglin that cannot hunt (its saved `CannotHunt`),
/// a brute (`canHunt` is always false for one) and every recipient of an
/// unhuntable hoglin are skipped; a piglin that can hunt is called.
#[test]
#[ignore = "daily"]
fn an_anger_broadcast_skips_recipients_that_cannot_hunt_the_hoglin() {
    let mut huntable_events = Vec::new();
    let mut unhuntable_events = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        let mut victim = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        victim.ai.last_hurt_by = Some(Who::Mob(9));
        victim.ai.last_hurt_by_time = 5;
        let items = crate::items::Items::empty();
        let mut cannot_hunt = mob(3, Species::Piglin, Vec3::new(4.0, 64.0, 0.0));
        cannot_hunt.extra.piglin.cannot_hunt = true;
        let others = [
            mob(2, Species::Piglin, Vec3::new(4.0, 64.0, 0.0)).seen(None, &items),
            cannot_hunt.seen(None, &items),
            mob(4, Species::PiglinBrute, Vec3::new(4.0, 64.0, 0.0)).seen(None, &items),
            mob(9, Species::Hoglin, Vec3::new(3.0, 64.0, 0.0)).seen(None, &items),
        ];
        w.others = &others;
        piglin_sense(&mut victim, &w);
        let mut lr = crate::mobs::world::level_random(1);
        before_goals(&mut victim, &w, &mut lr, &mut huntable_events);

        // The same hit by a hoglin that cannot be hunted calls no one.
        let others = [
            mob(2, Species::Piglin, Vec3::new(4.0, 64.0, 0.0)).seen(None, &items),
            {
                let mut h = mob(9, Species::Hoglin, Vec3::new(3.0, 64.0, 0.0));
                h.extra.cannot_be_hunted = true;
                h.seen(None, &items)
            },
        ];
        w.others = &others;
        victim.extra.piglin.hurt_seen = 0;
        victim.ai.last_hurt_by_time = 6;
        before_goals(&mut victim, &w, &mut lr, &mut unhuntable_events);
    });
    if !ran {
        return;
    }
    let called = |events: &[MobEvent]| {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::PiglinAngerTarget { mob, .. } => Some(*mob),
                _ => None,
            })
            .collect::<Vec<u32>>()
    };
    assert_eq!(
        called(&huntable_events),
        [2],
        "only the piglin that can hunt is called to a hoglin attacker: \
         {huntable_events:?}"
    );
    assert!(
        called(&unhuntable_events).is_empty(),
        "an unhuntable hoglin calls no recipient: {unhuntable_events:?}"
    );
}

/// `findNearestValidAttackTarget`: while `UNIVERSAL_ANGER` lasts, a piglin whose
/// `ANGRY_AT` player is gone goes for the next player it sees, gold armour or not.
#[test]
#[ignore = "daily"]
fn universal_anger_makes_a_piglin_hostile_to_a_gold_wearer() {
    let mut hostile = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        let mut player = test_player(Vec3::new(2.0, 64.0, 0.0));
        player.gold_armor = true;
        w.player = Some(player);
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        hostile.push(hostile_to_player(&piglin, &w));
        piglin.extra.piglin.universal_anger = 600;
        hostile.push(hostile_to_player(&piglin, &w));
    });
    if !ran {
        return;
    }
    assert_eq!(hostile, [false, true]);
}

/// `PiglinAi.setAngerTarget`: a piglin angered by a hoglin starts the
/// `HUNTED_RECENTLY` wait (600-2400 ticks), so it does not hunt again at
/// once; a piglin that cannot hunt starts none.
#[test]
#[ignore = "daily"]
fn a_piglin_hit_by_a_hoglin_waits_before_hunting_again() {
    let mut waits = Vec::new();
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        let hoglin = mob(9, Species::Hoglin, Vec3::new(2.0, 64.0, 0.0));
        let others = [hoglin.seen(None, &crate::items::Items::empty())];
        w.others = &others;
        for cannot_hunt in [false, true] {
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            piglin.extra.piglin.hunt_wait = Some(42);
            piglin.extra.piglin.cannot_hunt = cannot_hunt;
            piglin.ai.last_hurt_by = Some(Who::Mob(9));
            piglin.ai.last_hurt_by_time = 5;
            let mut events = Vec::new();
            let mut lr = crate::mobs::world::level_random(1);
            before_goals(&mut piglin, &w, &mut lr, &mut events);
            waits.push(piglin.extra.piglin.hunt_wait.unwrap());
        }
    });
    if !ran {
        return;
    }
    assert!(
        (600..=2400).contains(&waits[0]),
        "the victim waits before hunting again: {}",
        waits[0]
    );
    assert_eq!(waits[1], 42, "a piglin that cannot hunt starts no wait");
}
