//! Regression coverage for the brain's actual StartAttacking behavior.
use super::*;
use crate::mobs::world::{test_player, with_test_world};
use crate::mobs::{MobHooks, PlayerView, TargetChange};
use std::sync::{Arc, Mutex};

struct Decide {
    outcome: TargetChange,
    calls: Mutex<Vec<(u32, bool, Option<Who>)>>,
}
impl MobHooks for Decide {
    fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
        false
    }
    fn can_grief(&self, _: u32, rule: bool) -> bool {
        rule
    }
    fn grief_hooked(&self) -> bool {
        false
    }
    fn living_visibility(&self, _: &PlayerView, _: u32, visibility: f64) -> f64 {
        visibility
    }
    fn living_change_target(
        &self,
        mob: &mut Mob,
        _: &MobWorld<'_>,
        brain: bool,
        proposed: Option<Who>,
    ) -> TargetChange {
        self.calls.lock().unwrap().push((mob.id, brain, proposed));
        self.outcome
    }
}

#[test]
#[ignore = "daily"]
fn start_attacking_brain_honors_cancel_and_redirect() {
    // First obtain a real mob view to which the hook can redirect.
    let mut redirected = None;
    assert!(
        with_test_world(&[], |_, types| {
            let kind = Arc::new(types.types["minecraft:iron_golem"].clone());
            redirected = Some(
                Mob::new(8, kind, Vec3::new(2.5, 64.0, 0.5), 0.0)
                    .seen(None, &crate::items::Items::empty()),
            );
        }),
        "prepared entity resources are required"
    );
    let others = [redirected.unwrap()];
    assert!(
        with_test_world(&others, |world, types| {
            let kind = Arc::new(types.types["minecraft:breeze"].clone());
            for (outcome, expected_start, expected_target) in [
                (TargetChange::Keep, false, None),
                (
                    TargetChange::Set(Some(Who::Mob(8))),
                    true,
                    Some(Who::Mob(8)),
                ),
                (TargetChange::Set(Some(Who::Mob(999))), false, None),
            ] {
                let hook = Decide {
                    outcome,
                    calls: Mutex::new(Vec::new()),
                };
                let mut world = world.clone();
                world.player = Some(test_player(Vec3::new(1.5, 64.0, 0.5)));
                world.mob_hooks = Some(&hook);
                let mut mob = Mob::new(7, kind.clone(), Vec3::new(0.5, 64.0, 0.5), 0.0);
                init(&mut mob, 7);
                mem(&mut mob).nearest_attackable.set(Who::Player);
                let mut behavior = B::StartAttacking(false, Finder::NearestAttackable);
                let mut level = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Bx {
                    w: &world,
                    level: &mut level.level(),
                    events: &mut events,
                    now: 0,
                };
                assert_eq!(behavior.try_start(&mut mob, &mut cx), expected_start);
                assert_eq!(attack_target(&mob), expected_target);
                assert_eq!(mob.ai.target, expected_target);
                assert_eq!(*hook.calls.lock().unwrap(), [(7, true, Some(Who::Player))]);
            }
        }),
        "prepared entity resources are required"
    );
}

#[test]
#[ignore = "daily"]
fn living_rescan_preserves_ties_and_forgets_old_visibility_and_departures() {
    let mut cow = Mob::new(
        9,
        crate::mobs::sensor_scan_tests::kind(),
        Vec3::new(10.5, 64.0, 0.5),
        0.0,
    );
    cow.invisible = true;
    let others = [cow.seen(None, &crate::items::Items::empty())];
    assert!(with_test_world(&others, |world, types| {
        let mut w = world.clone();
        w.player = Some(test_player(Vec3::new(-9.5, 64.0, 0.5)));
        let kind = Arc::new(types.types["minecraft:creaking"].clone());
        let mut m = Mob::new(7, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.attrs.follow_range = 16.0;
        init(&mut m, 7);

        let other = Who::Mob(9);
        sense_living(&mut m, &w);
        assert_eq!(mem_ref(&m).mobs.get().unwrap(), &[other, Who::Player]);
        assert!(!visible_contains(&mut m, &w, other));

        // The current target ignores invisibility, but only on the next scan.
        mem(&mut m).attack_target.set(other);
        sense_living(&mut m, &w);
        mem(&mut m).mobs.get_mut().unwrap().clear();
        assert_eq!(find_closest(&mut m, &w, |_, _| true), Some(other));

        m.position = Vec3::new(64.0, 64.0, 0.5);
        sense_living(&mut m, &w);
        assert!(!mem_ref(&m).mobs.present());
        assert!(mem_ref(&m).visible_mobs.get().unwrap().list.is_empty());
    }));
}

/// `Sensor.isEntityTargetable` / `isEntityAttackable` scale the follow
/// range by the target's visibility: a bare invisible zombie at 10 blocks is
/// beyond a creaking's 2-block floor (16 * 0.07), and the zombie its
/// `ATTACK_TARGET` memory holds ignores invisibility testing in both.
#[test]
#[ignore = "daily"]
fn brain_sensors_scale_the_range_by_a_mobs_visibility() {
    let items = crate::items::Items::empty();
    for (name, x, invisible, current, expected) in [
        ("a visible zombie at 10 blocks", 10.5, false, false, true),
        (
            "a bare invisible zombie at 10 blocks (16 * 0.07, floored to 2)",
            10.5,
            true,
            false,
            false,
        ),
        (
            "the invisible zombie at 1.5 blocks, inside the floor",
            2.0,
            true,
            false,
            true,
        ),
        (
            "the invisible zombie at 10 blocks as the attack target",
            10.5,
            true,
            true,
            true,
        ),
    ] {
        let mut seen_pair = None;
        assert!(
            with_test_world(&[], |_, types| {
                let mut zombie = Mob::new(
                    9,
                    Arc::new(types.types["minecraft:zombie"].clone()),
                    Vec3::new(x, 64.0, 0.5),
                    0.0,
                );
                zombie.invisible = invisible;
                seen_pair = Some(zombie.seen(None, &items));
            }),
            "prepared entity resources are required"
        );
        let others = [seen_pair.unwrap()];
        assert!(
            with_test_world(&others, |world, types| {
                let mut w = world.clone();
                w.others = &others;
                let creaking = Arc::new(types.types["minecraft:creaking"].clone());
                let mut m = Mob::new(7, creaking, Vec3::new(0.5, 64.0, 0.5), 0.0);
                m.attrs.follow_range = 16.0;
                init(&mut m, 7);
                if current {
                    mem(&mut m).attack_target.set(Who::Mob(9));
                }
                assert_eq!(targetable(&mut m, &w, Who::Mob(9)), expected, "{name}");
                assert_eq!(attackable(&mut m, &w, Who::Mob(9)), expected, "{name}");
            }),
            "prepared entity resources are required"
        );
    }
}

/// `Sensor.isEntityAttackable` (`TargetingConditions.forCombat`) asks
/// `canAttack`, whose target side is `canBeSeenAsEnemy`: an invulnerable
/// player (the abilities flag or the entity flag/window, both carried on
/// `PlayerView::invulnerable`) is never acquired, and neither is an
/// invulnerable-flagged mob or a ghast (`Mob.asValidTarget`).
#[test]
#[ignore = "daily"]
fn brain_attackable_refuses_invulnerable_and_ghast_targets() {
    let mut seen_pair = None;
    assert!(
        with_test_world(&[], |_, types| {
            let seen = |id, name, at| {
                Mob::new(
                    id,
                    Arc::new(types.types[name].clone()),
                    Vec3::new(at, 64.0, 0.5),
                    0.0,
                )
                .seen(None, &crate::items::Items::empty())
            };
            seen_pair = Some((
                seen(8, "minecraft:ghast", 4.5),
                seen(9, "minecraft:zombie", 6.5),
            ));
        }),
        "prepared entity resources are required"
    );
    let (ghast, zombie) = seen_pair.unwrap();
    let mut flagged = zombie.clone();
    flagged.invulnerable = true;
    // Each seen row under test in its own world, so the row the world
    // snapshot carries is the one being asked about.
    let rows = [
        (ghast, 8, false, "a ghast is never a brain target"),
        (
            flagged,
            9,
            false,
            "an invulnerable-flagged mob is never acquired",
        ),
        (zombie, 9, true, "an ordinary mob still is"),
    ];
    for (target, id, expected, why) in rows {
        assert!(
            with_test_world(&[target], |world, types| {
                let breeze = Arc::new(types.types["minecraft:breeze"].clone());
                let b = Mob::new(7, breeze, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let zombie_kind = Arc::new(types.types["minecraft:zombie"].clone());
                let z = Mob::new(10, zombie_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                assert_eq!(can_attack(&z, world, Who::Mob(id)), expected, "{why}");
                // The player arm, on the breeze whose `canAttack` names players.
                for invulnerable in [false, true] {
                    let mut w = world.clone();
                    let mut player = test_player(Vec3::new(1.5, 64.0, 0.5));
                    player.invulnerable = invulnerable;
                    w.player = Some(player);
                    assert_eq!(
                        can_attack(&b, &w, Who::Player),
                        !invulnerable,
                        "a breeze acquires the player only while he can be seen as an enemy"
                    );
                }
            }),
            "prepared entity resources are required"
        );
    }
}
