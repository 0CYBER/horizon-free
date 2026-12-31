use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::with_built_test_world;
use crate::mobs::world::{test_player, with_test_world};
use std::sync::Arc;

fn mob(id: u32, species: Species, at: Vec3) -> Mob {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = species;
    Mob::new(id, kind, at, 0.0)
}
/// Tick the target goals as the AI tick does, past their random interval,
/// until one takes a target.
fn acquire(m: &mut Mob, w: &MobWorld) -> Option<Who> {
    let mut targets = std::mem::take(&mut m.ai.targets);
    let mut level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let mut cx = Cx {
        w,
        level: &mut level.level(),
        events: &mut events,
    };
    for _ in 0..200 {
        targets.tick(m, &mut cx);
        if m.ai.target.is_some() {
            break;
        }
    }
    let taken = m.ai.target;
    m.ai.targets = targets;
    taken
}
/// Tick the post-goals step once, as the mob tick does: a piglin's
/// brain, a brute's own step.
fn step_once(m: &mut Mob, w: &MobWorld) {
    if m.species() == Species::PiglinBrute {
        let mut events = Vec::new();
        brute_step(m, w, &mut crate::mobs::world::level_random(0), &mut events);
    } else {
        tick_brain(m, w, &mut Vec::new());
    }
}
/// Tick the target goals (`GoalSelector.tick`) until `want` is held: a
/// lower branch may be taken first and replaced by a higher one, as in play.
fn acquire_until(m: &mut Mob, w: &MobWorld, want: Who) -> Option<Who> {
    let mut targets = std::mem::take(&mut m.ai.targets);
    let mut level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let mut cx = Cx {
        w,
        level: &mut level.level(),
        events: &mut events,
    };
    for _ in 0..400 {
        targets.tick(m, &mut cx);
        if m.ai.target == Some(want) {
            break;
        }
    }
    let taken = m.ai.target;
    m.ai.targets = targets;
    taken
}

/// `PiglinAi.findNearestValidAttackTarget`: a visible nemesis (a wither
/// skeleton here) outranks a player not wearing gold, and an `ANGRY_AT`
/// player outranks the nemesis.
#[test]
#[ignore = "daily"]
fn a_piglin_picks_its_anger_then_a_nemesis_then_a_goldless_player() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items)];
    for angry in [false, true] {
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            register_piglin(&mut piglin);
            if angry {
                set_guarded_anger_target(&mut piglin, None);
                piglin.ai.target = None;
            }
            piglin_sense(&mut piglin, &w);
            let want = if angry {
                Some(Who::Player)
            } else {
                Some(Who::Mob(2))
            };
            assert_eq!(acquire(&mut piglin, &w), want, "angry={angry}");
        });
        assert!(ran, "vanilla data is missing");
    }
}

/// `PiglinBruteAi.findNearestValidAttackTarget`: the nemesis a brute
/// attacks is a wither skeleton or the wither boss.
#[test]
#[ignore = "daily"]
fn a_brute_attacks_a_visible_wither_boss() {
    let wither = mob(2, Species::Wither, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [wither.seen(None, &items)];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        w.others = &others;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
    });
    assert!(ran, "vanilla data is missing");
}

/// `Sensor.isEntityTargetable` / `isEntityAttackable` scale the follow
/// range by the target's visibility (`TargetingConditions.test`:
/// `max(range * getVisibilityPercent, 2)`): a bare invisible mob at 10
/// blocks is beyond a piglin's 2-block floor, a fully armoured invisible
/// one (16 * 0.7 * 1.0) is not, and a worn piglin head halves the range
/// to a piglin. The current attack target ignores invisibility testing
/// in every arm, including a broadcast recipient's.
#[test]
#[ignore = "daily"]
fn brain_sensors_scale_the_range_by_a_mobs_visibility() {
    use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS};
    // The piglin head's `mob_visibility` is its item's default component.
    let mut items = crate::items::Items::empty();
    let ran = with_test_world(&[], |w, _| items = w.items.expect("the item table").clone());
    assert!(ran, "vanilla data is missing");
    let seen_of = |species: Species, x: f64, invisible: bool, worn: &[&str]| {
        let mut target = mob(2, species, Vec3::new(x, 64.0, 0.0));
        target.invisible = invisible;
        for (slot, item) in [FEET, LEGS, CHEST, HEAD].into_iter().zip(worn.iter()) {
            target.extra.set_slot_id(slot, Some((*item).into()));
        }
        target.seen(None, &items)
    };
    let armour = [
        "minecraft:iron_boots",
        "minecraft:iron_leggings",
        "minecraft:iron_chestplate",
        "minecraft:iron_helmet",
    ];
    for (name, seen, expected) in [
        (
            "a visible wither skeleton at 10 blocks",
            seen_of(Species::WitherSkeleton, 10.0, false, &[]),
            true,
        ),
        (
            "a bare invisible wither skeleton at 10 blocks (16 * 0.07, floored to 2)",
            seen_of(Species::WitherSkeleton, 10.0, true, &[]),
            false,
        ),
        (
            "the same invisible skeleton at 1.5 blocks, inside the floor",
            seen_of(Species::WitherSkeleton, 1.5, true, &[]),
            true,
        ),
        (
            "a fully armoured invisible skeleton at 10 blocks (16 * 0.7)",
            seen_of(Species::WitherSkeleton, 10.0, true, &armour),
            true,
        ),
        (
            "a zombie in a piglin head at 10 blocks (16 * 0.5)",
            seen_of(
                Species::Zombie,
                10.0,
                false,
                &["", "", "", "minecraft:piglin_head"],
            ),
            false,
        ),
        (
            "the same zombie at 7 blocks",
            seen_of(
                Species::Zombie,
                7.0,
                false,
                &["", "", "", "minecraft:piglin_head"],
            ),
            true,
        ),
    ] {
        let others = [seen];
        let ran = with_test_world(&others, |w, _| {
            let mut w = w.clone();
            w.others = &others;
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            Arc::make_mut(&mut piglin.kind).id = "minecraft:piglin".into();
            piglin.attrs.follow_range = 16.0;
            assert_eq!(visible(&mut piglin, &w, Who::Mob(2)), expected, "{name}");
            assert_eq!(
                attackable(&mut piglin, &w, Who::Mob(2), true),
                expected,
                "{name}"
            );
            assert_eq!(
                attackable(&mut piglin, &w, Who::Mob(2), false),
                expected,
                "{name} (ignoring line of sight)"
            );
            let mut recipient = mob(3, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            recipient.kind = piglin.kind.clone();
            let recipient = recipient.seen(None, &items);
            assert_eq!(
                recipient_attackable(&recipient, &w, Who::Mob(2)),
                expected,
                "{name} (broadcast recipient)"
            );
        });
        assert!(ran, "vanilla data is missing");
    }
    // The current attack target ignores invisibility testing: the same
    // bare invisible skeleton at 10 blocks.
    let others = [seen_of(Species::WitherSkeleton, 10.0, true, &[])];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        w.others = &others;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        piglin.attrs.follow_range = 16.0;
        set_anger_target(&mut piglin, Who::Mob(2), None);
        assert!(!visible(&mut piglin, &w, Who::Mob(2)), "not yet the target");
        assert!(!angry_mob_valid(&piglin, &w), "scaled range is 2 blocks");
        piglin.ai.target = Some(Who::Mob(2));
        assert!(visible(&mut piglin, &w, Who::Mob(2)), "the attack target");
        assert!(attackable(&mut piglin, &w, Who::Mob(2), true));
        assert!(attackable(&mut piglin, &w, Who::Mob(2), false));
        assert!(angry_mob_valid(&piglin, &w));
        let mut recipient_mob = mob(3, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        recipient_mob.ai.target = Some(Who::Mob(2));
        let recipient = recipient_mob.seen(None, &items);
        assert!(recipient_attackable(&recipient, &w, Who::Mob(2)));
        // The player arm scales the same way, with the same exemption.
        let mut player = test_player(Vec3::new(10.0, 64.0, 0.0));
        player.invisible = true;
        w.player = Some(player);
        piglin.ai.target = None;
        assert!(
            !visible(&mut piglin, &w, Who::Player),
            "an invisible player at 10 blocks"
        );
        piglin.ai.target = Some(Who::Player);
        assert!(visible(&mut piglin, &w, Who::Player), "the attack target");
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinSpecificSensor.doTick`: the sensed player is
/// `NEAREST_TARGETABLE_PLAYER_NOT_WEARING_GOLD` only while it wears no
/// safe armour.
#[test]
#[ignore = "daily"]
fn the_sensor_remembers_a_goldless_player_only() {
    for gold in [false, true] {
        let ran = with_test_world(&[], |w, _| {
            let mut w = w.clone();
            let mut player = test_player(Vec3::new(2.0, 64.0, 0.0));
            player.gold_armor = gold;
            let uuid = player.uuid;
            w.player = Some(player);
            let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
            piglin_sense(&mut piglin, &w);
            assert_eq!(
                piglin.extra.piglin.gold_less_player,
                (!gold).then_some(uuid),
                "gold={gold}"
            );
        });
        assert!(ran, "vanilla data is missing");
    }
}

/// `PiglinBruteAi.findNearestValidAttackTarget`: an `ANGRY_AT` mob
/// outranks the visible player, however near.
#[test]
#[ignore = "daily"]
fn a_brutes_anger_at_a_mob_comes_before_the_player() {
    let zombie = mob(9, Species::ZombifiedPiglin, Vec3::new(4.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [zombie.seen(None, &items)];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        w.others = &others;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        set_anger_target(&mut brute, Who::Mob(9), None);
        // Vanilla's first branch returns the angry mob itself.
        assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(9)));
    });
    assert!(ran, "vanilla data is missing");
}

/// `MoveToTargetSink.tryComputePath` stamps `CANT_REACH_WALK_TARGET_SINCE`
/// when the fight walk cannot reach its target, `setAngerTarget` erases
/// it, and `StopAttackingIfTargetInvalid` drops the target once it is
/// over 200 ticks old.
#[test]
#[ignore = "daily"]
fn an_unreachable_target_is_given_up_after_200_ticks() {
    use horizon_world::registry::BlockRegistry;
    fn build(world: &mut crate::world::World, registry: &BlockRegistry) {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -4..4 {
            for cz in -4..4 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -16..16 {
            for z in -16..16 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        // A stone shell around the player's blocks at (8, 64..65, 0).
        for x in 7..10 {
            for y in 64..67 {
                for z in -1..2 {
                    if (x, y) != (8, 64) && (x, y, z) != (8, 65, 0) {
                        world.set(x, y, z, stone).unwrap();
                    }
                }
            }
        }
    }
    let ran = with_built_test_world(&[], build, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(8.0, 64.0, 0.0)));
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        piglin.ai.target = Some(Who::Player);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut goal = FightMelee::default();
        {
            let mut cx = Cx {
                w: &w,
                level: &mut level.level(),
                events: &mut events,
            };
            // The first tick only queues the walk (`walk` is set at its
            // end); the next ones try it.
            for _ in 0..3 {
                goal.tick(&mut piglin, &mut cx);
            }
        }
        let since = piglin
            .extra
            .piglin
            .cant_reach_since
            .expect("the walk failed");
        w.game_time = since + 201;
        let mut cx = Cx {
            w: &w,
            level: &mut level.level(),
            events: &mut events,
        };
        assert!(
            !goal.can_continue(&mut piglin, &mut cx),
            "tired of reaching"
        );
        goal.stop(&mut piglin, &mut cx);
        assert_eq!(piglin.ai.target, None, "the target is given up");
        // A fresh anger erases the can't-reach time.
        piglin.extra.piglin.cant_reach_since = Some(1);
        set_anger_target(&mut piglin, Who::Player, None);
        assert_eq!(piglin.extra.piglin.cant_reach_since, None);
    });
    assert!(ran, "vanilla data is missing");
}

/// Tick the fight goals once and say whether the melee goal started.
fn melee_running(m: &mut Mob, w: &MobWorld) -> bool {
    let mut goals = std::mem::take(&mut m.ai.goals);
    let mut level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    let mut cx = Cx {
        w,
        level: &mut level.level(),
        events: &mut events,
    };
    goals.tick(m, &mut cx);
    let running = goals.is_running("MeleeAttack");
    m.ai.goals = goals;
    running
}

/// A floor with a stone wall at x=2, between a piglin at the origin and
/// a player at x=5: within follow range, but out of sight.
fn wall_build(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
    let stone = registry.default_state("minecraft:stone").unwrap();
    for cx in -4..4 {
        for cz in -4..4 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    for x in -16..16 {
        for z in -16..16 {
            world.set(x, 63, z, stone).unwrap();
        }
    }
    for y in 64..67 {
        for z in -1..2 {
            world.set(2, y, z, stone).unwrap();
        }
    }
}

/// `Sensor.isEntityAttackableIgnoringLineOfSight`: the range is scaled
/// by the player's visibility (`TargetingConditions`), so an invisible
/// player 10 blocks away (scaled range 2) is no angry branch and does
/// not block the nemesis.
#[test]
#[ignore = "daily"]
fn an_invisible_player_beyond_the_scaled_range_does_not_block_the_nemesis() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items)];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        let mut player = test_player(Vec3::new(10.0, 64.0, 0.0));
        player.invisible = true;
        w.player = Some(player);
        w.others = &others;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        set_guarded_anger_target(&mut piglin, None);
        piglin.ai.target = None;
        assert!(!angry_player_valid(&piglin, &w), "scaled range is 2 blocks");
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.findNearestValidAttackTarget`: the universal-anger branch
/// needs the nearest *visible* attackable player; one behind a wall
/// falls through to the nemesis.
#[test]
#[ignore = "daily"]
fn an_unseen_universal_anger_player_does_not_block_the_nemesis() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(-3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items)];
    let ran = with_built_test_world(&others, wall_build, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(5.0, 64.0, 0.0)));
        w.others = &others;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        piglin.extra.piglin.universal_anger = 600;
        assert!(
            piglin_nemesis_gate(&piglin, &w),
            "the unseen player is no universal branch"
        );
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
    });
    assert!(ran, "vanilla data is missing");
}

/// The `ANGRY_AT` branch ignores line of sight: an angry player behind
/// a wall, within the scaled range, is still the target.
#[test]
#[ignore = "daily"]
fn an_occluded_angry_player_is_still_attacked() {
    let ran = with_built_test_world(&[], wall_build, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(5.0, 64.0, 0.0)));
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        set_guarded_anger_target(&mut piglin, None);
        piglin.ai.target = None;
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Player));
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinBruteAi.findNearestValidAttackTarget`: the visible player
/// branch precedes the nemesis, whatever the goals' interval rolls.
#[test]
#[ignore = "daily"]
fn a_brutes_nemesis_waits_for_the_visible_player() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items)];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        w.others = &others;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        assert!(
            !brute_nemesis_gate(&brute, &w),
            "the player branch is first"
        );
        assert_eq!(acquire(&mut brute, &w), Some(Who::Player));
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinBruteAi.isNearestValidAttackTarget`: a brute fighting the
/// visible player gives it up for an `ANGRY_AT` mob behind a wall —
/// the anger branch ignores line of sight and outranks the player,
/// and while it stands the nearer visible player is not re-picked.
#[test]
#[ignore = "daily"]
fn a_brute_switches_to_its_anger_behind_a_wall_over_the_visible_player() {
    let zombie = mob(9, Species::ZombifiedPiglin, Vec3::new(5.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [zombie.seen(None, &items)];
    let ran = with_built_test_world(&others, wall_build, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(-3.0, 64.0, 0.0)));
        w.others = &others;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        assert_eq!(acquire(&mut brute, &w), Some(Who::Player));
        set_anger_target(&mut brute, Who::Mob(9), None);
        assert!(!brute.sees(&w, Who::Mob(9)), "the wall hides the angry mob");
        step_once(&mut brute, &w);
        assert_eq!(
            brute.ai.target, None,
            "the player is no longer the nearest valid target"
        );
        assert_eq!(
            acquire_until(&mut brute, &w, Who::Mob(9)),
            Some(Who::Mob(9))
        );
        step_once(&mut brute, &w);
        assert_eq!(
            brute.ai.target,
            Some(Who::Mob(9)),
            "the anger branch still picks the mob over the player"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinBruteAi.isNearestValidAttackTarget`: a brute fighting a
/// nemesis gives it up for a visible attackable player — the player
/// branch stands between anger and nemesis.
#[test]
#[ignore = "daily"]
fn a_brute_switches_from_a_nemesis_to_a_visible_player() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items)];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        w.others = &others;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        step_once(&mut brute, &w);
        assert_eq!(
            brute.ai.target, None,
            "the nemesis is no longer the nearest valid target"
        );
        assert_eq!(
            acquire_until(&mut brute, &w, Who::Player),
            Some(Who::Player)
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinBruteAi.isNearestValidAttackTarget`: a brute fighting a
/// wither skeleton gives it up for a nearer nemesis — here the wither
/// boss, which the nemesis branch names beside the skeleton.
#[test]
#[ignore = "daily"]
fn a_brute_switches_to_a_nearer_wither_boss() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(6.0, 64.0, 0.0));
    let wither = mob(3, Species::Wither, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let first = [skeleton.seen(None, &items)];
    let both = [skeleton.seen(None, &items), wither.seen(None, &items)];
    let ran = with_test_world(&first, |w, _| {
        let mut w = w.clone();
        w.others = &first;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
        w.others = &both;
        step_once(&mut brute, &w);
        assert_eq!(
            brute.ai.target, None,
            "the skeleton is no longer the nearest valid target"
        );
        assert_eq!(
            acquire_until(&mut brute, &w, Who::Mob(3)),
            Some(Who::Mob(3))
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinBruteAi.findNearestValidAttackTarget`'s nemesis branch names
/// only wither skeletons and the wither: a nearer non-nemesis mob does
/// not displace a held nemesis, with or without the species index (the
/// index-less fallback scan must apply the same species filter).
#[test]
#[ignore = "daily"]
fn a_brute_keeps_its_nemesis_over_a_nearer_non_nemesis() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(6.0, 64.0, 0.0));
    let zombie = mob(3, Species::Zombie, Vec3::new(2.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let first = [skeleton.seen(None, &items)];
    let both = [skeleton.seen(None, &items), zombie.seen(None, &items)];
    let ran = with_test_world(&first, |w, _| {
        let mut w = w.clone();
        w.others = &first;
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.0, 64.0, 0.0));
        register_brute(&mut brute);
        assert_eq!(acquire(&mut brute, &w), Some(Who::Mob(2)));
        w.others = &both;
        let slots = crate::mobs::species_slots::SpeciesSlots::new(&both);
        for indexed in [false, true] {
            w.species_slots = indexed.then_some(&slots);
            step_once(&mut brute, &w);
            assert_eq!(
                brute.ai.target,
                Some(Who::Mob(2)),
                "a nearer zombie is not a nemesis (species index: {indexed})"
            );
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.findNearestValidAttackTarget`: the nemesis branch precedes
/// the gold-less player, whatever the goals' interval rolls.
#[test]
#[ignore = "daily"]
fn a_piglins_goldless_player_waits_for_the_nemesis() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items)];
    let ran = with_test_world(&others, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        w.others = &others;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        piglin_sense(&mut piglin, &w);
        assert!(piglin.extra.piglin.nemesis.is_some(), "the nemesis is seen");
        assert!(
            !piglin_gold_less_player(&piglin, &w),
            "the nemesis branch is first"
        );
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.isNearestValidAttackTarget`: a piglin fighting a nemesis
/// gives it up for an `ANGRY_AT` mob behind a wall — the anger branch
/// ignores line of sight and outranks the nemesis, and while it stands
/// the nemesis is not re-picked.
#[test]
#[ignore = "daily"]
fn a_piglin_switches_to_its_anger_behind_a_wall_over_a_nemesis() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(-3.0, 64.0, 0.0));
    let zombie = mob(9, Species::ZombifiedPiglin, Vec3::new(5.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let others = [skeleton.seen(None, &items), zombie.seen(None, &items)];
    let ran = with_built_test_world(&others, wall_build, |w, _| {
        let mut w = w.clone();
        w.others = &others;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
        set_anger_target(&mut piglin, Who::Mob(9), None);
        assert!(
            !piglin.sees(&w, Who::Mob(9)),
            "the wall hides the angry mob"
        );
        step_once(&mut piglin, &w);
        assert_eq!(
            piglin.ai.target, None,
            "the nemesis is no longer the nearest valid target"
        );
        assert_eq!(
            acquire_until(&mut piglin, &w, Who::Mob(9)),
            Some(Who::Mob(9))
        );
        step_once(&mut piglin, &w);
        assert_eq!(
            piglin.ai.target,
            Some(Who::Mob(9)),
            "the anger branch still picks the mob over the nemesis"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.isNearestValidAttackTarget`: a piglin fighting a player
/// not wearing gold keeps it while it is still the sensed gold-less
/// player, and gives it up for a nemesis the sensor then sees — the
/// nemesis branch stands between the anger branches and the gold-less
/// player.
#[test]
#[ignore = "daily"]
fn a_piglin_switches_from_a_goldless_player_to_a_nemesis() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let first: [Seen; 0] = [];
    let both = [skeleton.seen(None, &items)];
    let ran = with_test_world(&first, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(2.0, 64.0, 0.0)));
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        piglin_sense(&mut piglin, &w);
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Player));
        step_once(&mut piglin, &w);
        assert_eq!(
            piglin.ai.target,
            Some(Who::Player),
            "the sensed gold-less player is still the nearest valid target"
        );
        w.others = &both;
        piglin_sense(&mut piglin, &w);
        assert!(
            piglin.extra.piglin.nemesis.is_some(),
            "the sensor now sees the nemesis"
        );
        step_once(&mut piglin, &w);
        assert_eq!(
            piglin.ai.target, None,
            "the gold-less player is no longer the nearest valid target"
        );
        assert_eq!(
            acquire_until(&mut piglin, &w, Who::Mob(2)),
            Some(Who::Mob(2))
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.isNearestValidAttackTarget`: a piglin fighting a wither
/// skeleton gives it up for a nearer nemesis — here the wither boss,
/// which the nemesis branch names beside the skeleton.
#[test]
#[ignore = "daily"]
fn a_piglin_switches_to_a_nearer_wither_boss() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(6.0, 64.0, 0.0));
    let wither = mob(3, Species::Wither, Vec3::new(3.0, 64.0, 0.0));
    let items = crate::items::Items::empty();
    let first = [skeleton.seen(None, &items)];
    let both = [skeleton.seen(None, &items), wither.seen(None, &items)];
    let ran = with_test_world(&first, |w, _| {
        let mut w = w.clone();
        w.others = &first;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        assert_eq!(acquire(&mut piglin, &w), Some(Who::Mob(2)));
        step_once(&mut piglin, &w);
        assert_eq!(
            piglin.ai.target,
            Some(Who::Mob(2)),
            "the only nemesis is still the nearest valid target"
        );
        w.others = &both;
        piglin_sense(&mut piglin, &w);
        step_once(&mut piglin, &w);
        assert_eq!(
            piglin.ai.target, None,
            "the skeleton is no longer the nearest valid target"
        );
        assert_eq!(
            acquire_until(&mut piglin, &w, Who::Mob(3)),
            Some(Who::Mob(3))
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.isNearestValidAttackTarget`: acquisition and the
/// held-target check name the same nemesis on uneven ground. The
/// sensor orders from the feet, so it senses the skeleton at
/// (3, 64, 0) over the wither at (3.1, 65, 0); a live scan from the
/// eyes (eye height 1.3 in this helper) would order them the other
/// way and re-take a target the check keeps clearing.
#[test]
#[ignore = "daily"]
fn a_piglin_acquires_the_sensed_nemesis_not_the_eye_nearest() {
    let skeleton = mob(2, Species::WitherSkeleton, Vec3::new(3.0, 64.0, 0.0));
    let wither = mob(3, Species::Wither, Vec3::new(3.1, 65.0, 0.0));
    let items = crate::items::Items::empty();
    let both = [skeleton.seen(None, &items), wither.seen(None, &items)];
    let ran = with_test_world(&both, |w, _| {
        let mut w = w.clone();
        w.others = &both;
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        piglin_sense(&mut piglin, &w);
        assert_eq!(
            piglin.extra.piglin.nemesis,
            Some(Who::Mob(2)),
            "the sensor orders nemeses from the feet"
        );
        assert_eq!(
            acquire(&mut piglin, &w),
            Some(Who::Mob(2)),
            "acquisition takes the sensed nemesis, not the eye-nearest"
        );
        for _ in 0..3 {
            piglin_sense(&mut piglin, &w);
            step_once(&mut piglin, &w);
            assert_eq!(
                piglin.ai.target,
                Some(Who::Mob(2)),
                "the held sensed nemesis is not cleared and re-taken"
            );
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinSpecificSensor` remembers the player entity itself: a gold
/// wearer rebound as the selected player before the next sensor tick
/// does not inherit the gold-less memory.
#[test]
#[ignore = "daily"]
fn a_goldless_memory_does_not_transfer_to_a_rebound_player() {
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        let mut sensed = test_player(Vec3::new(2.0, 64.0, 0.0));
        sensed.uuid = [1, 0, 0, 0];
        w.player = Some(sensed);
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        piglin_sense(&mut piglin, &w);
        assert!(
            piglin_gold_less_player(&piglin, &w),
            "the sensed gold-less player passes the gate"
        );
        let mut rebound = test_player(Vec3::new(1.0, 64.0, 0.0));
        rebound.uuid = [2, 0, 0, 0];
        rebound.gold_armor = true;
        w.player = Some(rebound);
        assert!(
            !piglin_gold_less_player(&piglin, &w),
            "a different, gold-wearing player is not the sensed one"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinSpecificSensor` over every player: the tick's player wearing
/// gold does not hide a farther player wearing none — the gold-less
/// memory is that player, and the gate passes for them (tested as the
/// tick's player), not for the gold wearer.
#[test]
#[ignore = "daily"]
fn the_sensor_remembers_the_goldless_player_past_a_gold_wearer() {
    use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        let mut wearer = test_player(Vec3::new(2.0, 64.0, 0.0));
        wearer.uuid = [0, 0, 0, 1];
        wearer.gold_armor = true;
        let mut goldless = test_player(Vec3::new(5.0, 64.0, 0.0));
        goldless.uuid = [0, 0, 0, 2];
        let selection = PlayerSelection::new(
            vec![
                TickPlayer {
                    entity_id: 100,
                    connection: None,
                    view: wearer.clone(),
                },
                TickPlayer {
                    entity_id: 200,
                    connection: Some(7),
                    view: goldless,
                },
            ],
            Some(100),
        )
        .unwrap();
        w.player = Some(wearer);
        w.player_identity = Some(([0, 0, 0, 1], 100));
        w.player_selection = Some(&selection);
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.0, 64.0, 0.0));
        register_piglin(&mut piglin);
        piglin_sense(&mut piglin, &w);
        assert_eq!(
            piglin.extra.piglin.gold_less_player,
            Some([0, 0, 0, 2]),
            "the farther gold-less player is remembered"
        );
        assert!(
            !piglin_gold_less_player(&piglin, &w),
            "the gold wearer is not the sensed player"
        );
        assert!(
            w.as_player(&mut piglin, PlayerKey(Some(200)), |m, w| {
                piglin_gold_less_player(m, w)
            }),
            "tested as the gold-less player, the gate passes"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `MoveToTargetSink.checkExtraStartConditions`: reaching the target
/// erases the can't-reach time even when no path is active, so an
/// adjacent target is not dropped 201 ticks after an old stamp.
#[test]
#[ignore = "daily"]
fn reaching_the_target_erases_the_cant_reach_time_without_a_path() {
    let ran = with_built_test_world(&[], wall_build, |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(0.9, 64.0, 0.5)));
        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.5, 64.0, 0.5));
        piglin.ai.target = Some(Who::Player);
        piglin.extra.piglin.cant_reach_since = Some(w.game_time);
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut goal = FightMelee::default();
        let mut cx = Cx {
            w: &w,
            level: &mut level.level(),
            events: &mut events,
        };
        goal.tick(&mut piglin, &mut cx);
        assert_eq!(piglin.extra.piglin.cant_reach_since, None);
    });
    assert!(ran, "vanilla data is missing");
}

/// A brute's `BehaviorUtils.isWithinAttackRange(body, target, 1)` test
/// is always melee (`Mob.canUseNonMeleeWeapon` is false; `Piglin` alone
/// overrides it, and a crossbow piglin's walk-stop is its crossbow
/// goal's, tested in `illager.rs`): holding a crossbow at six blocks —
/// inside projectile range less the margin, beyond melee range — a
/// brute keeps walking and does not melee.
#[test]
#[ignore = "daily"]
fn a_brute_holding_a_crossbow_keeps_walking_beyond_melee_range() {
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(6.5, 64.0, 0.5)));
        let walk_at = |m: &mut Mob, w: &MobWorld| {
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut goal = FightMelee::default();
            goal.tick(
                m,
                &mut Cx {
                    w,
                    level: &mut level.level(),
                    events: &mut events,
                },
            );
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, MobEvent::DamagePlayer { .. })),
                "no melee strike beyond melee range: {events:?}"
            );
            goal.walk
        };
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.5, 64.0, 0.5));
        brute.ai.target = Some(Who::Player);
        brute.extra.set_main_hand(Some("minecraft:crossbow".into()));
        assert!(
            walk_at(&mut brute, &w),
            "a brute's attack range stays melee, crossbow or not"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `MeleeAttack.isHoldingUsableNonMeleeWeapon`: `Mob.canUseNonMeleeWeapon`
/// is false and only `Piglin` overrides it, so a crossbow in a brute's
/// hand never blocks its melee, while a piglin's does.
#[test]
#[ignore = "daily"]
fn a_brute_with_a_crossbow_still_melees_but_a_piglin_does_not() {
    let ran = with_test_world(&[], |w, _| {
        let mut w = w.clone();
        w.player = Some(test_player(Vec3::new(1.5, 64.0, 0.5)));
        let mut brute = mob(1, Species::PiglinBrute, Vec3::new(0.5, 64.0, 0.5));
        register_brute(&mut brute);
        brute.extra.set_main_hand(Some("minecraft:crossbow".into()));
        brute.ai.target = Some(Who::Player);
        assert!(
            melee_running(&mut brute, &w),
            "the brute melee is never weapon-blocked"
        );

        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.5, 64.0, 0.5));
        register_piglin(&mut piglin);
        piglin
            .extra
            .set_main_hand(Some("minecraft:crossbow".into()));
        piglin.ai.target = Some(Who::Player);
        assert!(
            !melee_running(&mut piglin, &w),
            "the piglin keeps its weapon test"
        );

        let mut piglin = mob(1, Species::Piglin, Vec3::new(0.5, 64.0, 0.5));
        register_piglin(&mut piglin);
        piglin
            .extra
            .set_main_hand(Some("minecraft:golden_sword".into()));
        piglin.ai.target = Some(Who::Player);
        assert!(melee_running(&mut piglin, &w), "a sword is a melee weapon");
    });
    assert!(ran, "vanilla data is missing");
}

/// `PiglinAi.setAngerTarget`: anger at a hoglin starts the hunt wait
/// (600–2400 ticks) on a piglin that may hunt; other anger does not,
/// and a brute never hunts.
#[test]
fn anger_at_a_hoglin_starts_the_hunt_wait() {
    let mut lr = crate::mobs::world::level_random(7);
    let mut control = LegacyRandom::new(7);
    let mut piglin = mob(1, Species::Piglin, Vec3::ZERO);
    set_anger_target(&mut piglin, Who::Mob(2), Some(&mut lr));
    let expected = 600 + control.next_int_bound(1801).unwrap();
    assert_eq!(piglin.extra.piglin.hunt_wait, Some(i64::from(expected)));

    let mut piglin = mob(1, Species::Piglin, Vec3::ZERO);
    set_anger_target(&mut piglin, Who::Player, None);
    assert_eq!(piglin.extra.piglin.hunt_wait, None);

    let mut piglin = mob(1, Species::Piglin, Vec3::ZERO);
    piglin.extra.piglin.cannot_hunt = true;
    set_anger_target(&mut piglin, Who::Mob(2), Some(&mut lr));
    assert_eq!(piglin.extra.piglin.hunt_wait, None, "cannot hunt");

    let mut brute = mob(1, Species::PiglinBrute, Vec3::ZERO);
    set_anger_target(&mut brute, Who::Mob(2), Some(&mut lr));
    assert_eq!(brute.extra.piglin.hunt_wait, None, "a brute never hunts");
    assert_eq!(lr.next_int(), control.next_int());
}
