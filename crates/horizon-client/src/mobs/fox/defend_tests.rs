use super::*;
use crate::health::TestLevel;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::{test_player, with_built_test_world};
use std::sync::Arc;

/// The player the fox trusts, and the zombie that just hit it.
const TRUSTED: [i32; 4] = [3, 1, 4, 1];
const ZOMBIE: u32 = 9;

fn zombie() -> Seen {
    let mut kind = (*kind()).clone();
    kind.species = Species::Zombie;
    Mob::new(ZOMBIE, Arc::new(kind), Vec3::new(0.5, 64.0, 3.5), 0.0)
        .seen(None, &crate::items::Items::empty())
}

/// `Fox.DefendTrustedTargetGoal`: a fox whose trusted player was hit takes
/// that attacker as its target, growls (`FOX_AGGRO`), sets `DEFENDING` and
/// drops the flag when the goal stops.
#[test]
#[ignore = "daily"]
fn a_fox_defends_the_player_it_trusts() {
    let ran = with_built_test_world(
        &[zombie()],
        |_, _| {},
        |w, types| {
            let mut world = w.clone();
            let mut player = test_player(Vec3::new(0.5, 64.0, 1.5));
            player.uuid = TRUSTED;
            // `getLastHurtByMob` of the trusted player, and when.
            player.hurt_by = Some((crate::mobs::HurtWho::Mob(ZOMBIE), world.game_time));
            world.player = Some(player);
            let kind = Arc::new(types.types["minecraft:fox"].clone());
            let mut fox = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            add_trusted_entity(&mut fox, TRUSTED);
            register(&mut fox);
            let mut targets = std::mem::take(&mut fox.ai.targets);
            let mut level = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut level.level(),
                events: &mut events,
            };
            // `NearestAttackableTargetGoal`'s random interval: one try in five,
            // so tick until the goal takes its turn.
            let mut started = false;
            for _ in 0..40 {
                cx.events.clear();
                targets.tick(&mut fox, &mut cx);
                if targets.is_running("DefendTrustedTargetGoal") {
                    started = true;
                    break;
                }
            }
            assert!(started, "the fox took the defend goal");
            assert_eq!(
                fox.ai.target,
                Some(Who::Mob(ZOMBIE)),
                "it targets the attacker"
            );
            assert!(flag(&fox, DEFENDING), "and is defending");
            assert!(
                cx.events.iter().any(|e| matches!(
                    e,
                    MobEvent::Sound("entity.fox.aggro", at, 1.0, 1.0)
                        if *at == [0.5, 64.0, 0.5]
                )),
                "with a growl at its feet: {:?}",
                cx.events
            );
            // Out of the follow range the goal stops (`TargetGoal.stop`), and
            // `Fox.setTarget(null)` ends the defence.
            fox.position = Vec3::new(0.5, 64.0, 400.0);
            targets.tick(&mut fox, &mut cx);
            fox.ai.targets = targets;
            assert!(!flag(&fox, DEFENDING), "the stopped goal ends the defence");
            assert_eq!(fox.ai.target, None, "and drops the target");
        },
    );
    assert!(ran, "vanilla data is missing");
}

fn zombie_at(position: Vec3, invisible: bool) -> Seen {
    let mut kind = (*kind()).clone();
    kind.species = Species::Zombie;
    let mut m = Mob::new(ZOMBIE, Arc::new(kind), position, 0.0);
    m.invisible = invisible;
    m.seen(None, &crate::items::Items::empty())
}

/// `DefendTrustedTargetGoal.canUse` through `TargetingConditions.test`
/// for combat: an attacker allied to the fox (`isAlliedTo`) is never
/// defended against, and an invisible attacker's range shrinks with its
/// visibility (floored at 2 blocks), so one ten blocks away is unseen
/// where a visible one is defended against.
#[test]
#[ignore = "daily"]
fn a_fox_defends_only_against_the_seen_and_not_its_allies() {
    use crate::mobs::Teams;
    use crate::mobs::world::with_test_world;
    use crate::scoreboard::Scoreboard;
    use std::collections::HashMap;
    let mut board = Scoreboard::default();
    board.add_team("t");
    board.add_to_team("fox", "t");
    board.add_to_team("zombie", "t");
    let allied = Teams {
        player: None,
        mobs: HashMap::from([
            (1, board.players_team("fox").expect("the fox's team")),
            (
                ZOMBIE,
                board.players_team("zombie").expect("the zombie's team"),
            ),
        ]),
    };
    let far = Vec3::new(0.5, 64.0, 10.5);
    let near = Vec3::new(0.5, 64.0, 2.0);
    let cases: [(&str, Seen, bool, bool); 4] = [
        (
            "a visible stranger ten blocks away",
            zombie_at(far, false),
            false,
            true,
        ),
        (
            "that same zombie, invisible",
            zombie_at(far, true),
            false,
            false,
        ),
        (
            "the invisible zombie, up close",
            zombie_at(near, true),
            false,
            true,
        ),
        (
            "the visible zombie, on the fox's team",
            zombie_at(far, false),
            true,
            false,
        ),
    ];
    for (name, seen, on_team, expect) in cases {
        let mut out = None;
        let ran = with_test_world(&[seen], |w, types| {
            let mut world = w.clone();
            if on_team {
                world.teams = Arc::new(allied.clone());
            }
            let kind = Arc::new(types.types["minecraft:fox"].clone());
            let mut fox = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            out = Some(can_defend(&mut fox, &world, Who::Mob(ZOMBIE)));
        });
        let Some(out) = out.filter(|_| ran) else {
            return;
        };
        assert_eq!(out, expect, "{name}");
    }
}
