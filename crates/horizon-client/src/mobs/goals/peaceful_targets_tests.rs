use super::*;
use crate::mobs::world::{test_player, with_test_world};

/// `LivingEntity.canAttack` / `TargetingConditions.test`: in Peaceful a
/// hurt wolf neither takes its attacker (a player) as target nor picks one
/// by sight, while at Normal it does.
#[test]
#[ignore = "daily"]
fn peaceful_mobs_never_target_the_player() {
    assert!(
        with_test_world(&[], |w, types| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.5, 64.0, 0.5)));
            let kind = Arc::new(types.types["minecraft:wolf"].clone());
            let mut wolf = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            wolf.ai.last_hurt_by = Some(Who::Player);
            wolf.ai.last_hurt_by_time = 5;
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &w,
                level,
                events: &mut events,
            };
            assert!(
                HurtByTarget::default().can_use(&mut wolf, &mut cx),
                "normal"
            );
            assert!(wolf.can_target_player(&w, 16.0, false), "normal");

            let mut peaceful = w.clone();
            peaceful.difficulty = crate::mobs::spawning::LocalDifficulty::new(0, 18000, 0, 0.0);
            let mut cx = Cx {
                w: &peaceful,
                level,
                events: &mut events,
            };
            assert!(
                !HurtByTarget::default().can_use(&mut wolf, &mut cx),
                "peaceful"
            );
            assert!(!wolf.can_target_player(&peaceful, 16.0, false), "peaceful");
            assert!(!wolf.can_keep_target_player(&peaceful, 16.0), "peaceful");
        }),
        "vanilla data is missing"
    );
}

/// `TargetingConditions.forCombat().test` for the player: an invulnerable
/// player (the `Invulnerable` flag or its window) is no combat target,
/// as a creative one is not.
#[test]
#[ignore = "daily"]
fn an_invulnerable_player_is_no_for_combat_target() {
    assert!(
        with_test_world(&[], |w, types| {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(2.5, 64.0, 0.5)));
            let kind = Arc::new(types.types["minecraft:wolf"].clone());
            let mut wolf = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            assert!(wolf.can_target_player(&w, 16.0, false), "normal");

            let mut covered = w.clone();
            covered.player.as_mut().unwrap().invulnerable = true;
            assert!(
                !wolf.can_target_player(&covered, 16.0, false),
                "invulnerable"
            );
        }),
        "vanilla data is missing"
    );
}

/// `TargetingConditions.forCombat().test` asks `LivingEntity.canAttack`, which refuses a mob
/// that is `Entity.isInvulnerable`: `NearestAttackableTargetGoal` and `HurtByTargetGoal`
/// never take one, `TargetGoal.canContinueToUse` drops a target that becomes one, and
/// `AvoidEntityGoal` does not flee one.
#[test]
#[ignore = "daily"]
fn goals_leave_an_invulnerable_mob_alone() {
    let mut targets = Vec::new();
    let mut flees = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        let mob = |id: u32, name: &str, x: f64| {
            let kind = Arc::new(types.types[name].clone());
            Mob::new(id, kind, Vec3::new(x, 64.0, 0.5), 0.0)
        };
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        for hurt_by in [false, true] {
            // Whether the cow is invulnerable at each of the zombie's two goal ticks.
            for flags in [[false, false], [false, true], [true, true]] {
                let mut zombie = mob(1, "minecraft:zombie", 0.5);
                let mut goals = GoalSelector::default();
                if hurt_by {
                    zombie.ai.last_hurt_by = Some(Who::Mob(2));
                    zombie.ai.last_hurt_by_time = 5;
                    goals.add(1, HurtByTarget::default());
                } else {
                    goals.add(1, NearestTarget::species(&[Species::Cow], true).interval(0));
                }
                let mut cow = mob(2, "minecraft:cow", 2.5);
                targets.push(flags.map(|invulnerable| {
                    cow.invulnerable_flag = invulnerable;
                    let seen = [cow.seen(None, &crate::items::Items::empty())];
                    let world = MobWorld {
                        others: &seen,
                        ..w.clone()
                    };
                    let mut cx = Cx {
                        w: &world,
                        level: &mut level.level(),
                        events: &mut events,
                    };
                    goals.tick(&mut zombie, &mut cx);
                    zombie.ai.target
                }));
            }
        }
        for invulnerable in [false, true] {
            let mut creeper = mob(1, "minecraft:creeper", 0.5);
            let mut cat = mob(2, "minecraft:cat", 2.5);
            cat.invulnerable_flag = invulnerable;
            let seen = [cat.seen(None, &crate::items::Items::empty())];
            let world = MobWorld {
                others: &seen,
                ..w.clone()
            };
            let mut cx = Cx {
                w: &world,
                level: &mut level.level(),
                events: &mut events,
            };
            let mut goal = AvoidEntity::new(Avoid::Species(vec![Species::Cat]), 6.0, 1.0, 1.2);
            flees.push(goal.avoid_target(&mut creeper, &mut cx).is_some());
        }
    });
    assert!(ran, "vanilla data is missing");
    let cow = Some(Who::Mob(2));
    let expected = [[cow, cow], [cow, None], [None, None]];
    assert_eq!(targets, [expected; 2].concat());
    assert_eq!(flees, [true, false]);
}

/// `Mob.canAttack` refuses a Ghast, and `HurtByTargetGoal.canUse` ends
/// with `canAttack(lastHurtByMob)`: a ghast's fireball is not retaliated.
#[test]
#[ignore = "daily"]
fn a_hurt_mob_does_not_retaliate_against_a_ghast() {
    let mut seen = None;
    assert!(
        with_test_world(&[], |_, types| {
            let mob = |id: u32, name: &str, at: Vec3| {
                Mob::new(id, Arc::new(types.types[name].clone()), at, 0.0)
            };
            let ghast = mob(2, "minecraft:ghast", Vec3::new(2.5, 64.0, 0.5));
            let zombie = mob(3, "minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
            seen = Some([
                ghast.seen(None, &crate::items::Items::empty()),
                zombie.seen(None, &crate::items::Items::empty()),
            ]);
        }),
        "vanilla data is missing"
    );
    let Some(seen) = seen else { return };
    assert!(
        with_test_world(&seen, |w, types| {
            let kind = Arc::new(types.types["minecraft:cow"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w,
                level: &mut lr.level(),
                events: &mut events,
            };
            m.ai.last_hurt_by = Some(Who::Mob(2));
            m.ai.last_hurt_by_time = 5;
            assert!(
                !HurtByTarget::default().can_use(&mut m, &mut cx),
                "a ghast is not a valid attacker to retaliate against"
            );
            m.ai.last_hurt_by = Some(Who::Mob(3));
            m.ai.last_hurt_by_time = 6;
            assert!(
                HurtByTarget::default().can_use(&mut m, &mut cx),
                "a zombie attacker is retaliated against"
            );
        }),
        "vanilla data is missing"
    );
}
