//! `Warden.tick`'s dig cooldown for a persistence-required warden and
//! `Warden.canTargetEntity`, which leaves its allies and invulnerable
//! entities alone.

use super::*;
use crate::mobs::world::{test_player, with_test_world};
use crate::mobs::{Seen, Teams, leash};
use crate::save::uuid_text;
use crate::scoreboard::Scoreboard;
use std::sync::Arc;

const WARDEN_UUID: [i32; 4] = [1, 2, 3, 4];
const ZOMBIE_UUID: [i32; 4] = [5, 6, 7, 8];

fn warden_mob(types: &crate::mobs::MobTypes, id: u32) -> Mob {
    let kind = Arc::new(types.types["minecraft:warden"].clone());
    Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
}

/// A zombie `id` as the mobs' snapshot sees it, invulnerable or not.
fn zombie(id: u32, invulnerable: bool) -> Seen {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = Species::Zombie;
    let mut m = Mob::new(id, Arc::new(kind), Vec3::new(2.5, 64.0, 0.5), 0.0);
    m.invulnerable_flag = invulnerable;
    m.seen(None, &crate::items::Items::empty())
}

fn dig_cooldown(m: &mut Mob) -> i64 {
    warden_brain::mem(m).dig_cooldown.ttl()
}

/// `Warden.tick`: `isPersistenceRequired() || requiresCustomPersistence()`
/// refreshes the dig cooldown, which is what keeps a warden from digging away.
/// A custom name is neither of the two (`Mob.requiresCustomPersistence` is
/// "passenger or leashed"), so a `/summon`ed warden called Bob digs down and
/// is gone.
#[test]
#[ignore = "daily"]
fn only_a_persistent_or_leashed_warden_keeps_its_dig_cooldown() {
    let ran = with_test_world(&[], |w, types| {
        // What a warden holds a few ticks into its dig cooldown.
        let cases: [(&str, fn(&mut Mob), i64); 4] = [
            ("plain", |_| {}, 3),
            ("named", |m| m.custom_name = Some("Bob".into()), 3),
            ("persistent", |m| m.persistent = true, DIGGING_COOLDOWN),
            (
                "leashed",
                |m| m.extra.leash = Some(leash::Holder::Player),
                DIGGING_COOLDOWN,
            ),
        ];
        for (what, set, ttl) in cases {
            let mut m = warden_mob(types, 1);
            set(&mut m);
            warden_brain::mem(&mut m).dig_cooldown.set_ttl((), 3);
            pre_tick(&mut m, w, &mut Vec::new());
            assert_eq!(dig_cooldown(&mut m), ttl, "{what} warden");
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// `Warden.canTargetEntity`: `!isAlliedTo(entity) && !entity.isInvulnerable()`.
/// A warden on a player's team leaves that player and its other allies alone,
/// and it never hunts an invulnerable mob or an entity-invulnerable player.
#[test]
#[ignore = "daily"]
fn the_warden_leaves_its_allies_and_invulnerable_mobs_alone() {
    let mut board = Scoreboard::default();
    board.add_team("t");
    board.add_to_team("Steve", "t");
    board.add_to_team(&uuid_text(WARDEN_UUID), "t");
    board.add_to_team(&uuid_text(ZOMBIE_UUID), "t");
    let team_of = |uuid| board.players_team(&uuid_text(uuid)).expect("on team t");
    let warden_team = team_of(WARDEN_UUID);
    let zombie_team = team_of(ZOMBIE_UUID);
    // The warden alone on "t", and with the player and the zombie 2 on it.
    let alone = Teams {
        player: None,
        mobs: HashMap::from([(1, warden_team)]),
    };
    let allied = Teams {
        player: board.players_team("Steve"),
        mobs: HashMap::from([(1, warden_team), (2, zombie_team)]),
    };
    // The zombie 3 is invulnerable and on no team.
    let others = [zombie(2, false), zombie(3, true)];
    let player = test_player(Vec3::new(0.5, 64.0, 2.5));

    let ran = with_test_world(&others, |w, types| {
        let warden = warden_mob(types, 1);
        let mut w = w.clone();
        w.player = Some(player.clone());
        w.teams = Arc::new(allied.clone());
        assert!(!can_target(&w, warden.id, Who::Player), "an allied player");
        assert!(!can_target(&w, warden.id, Who::Mob(2)), "an allied mob");
        assert!(
            !can_target(&w, warden.id, Who::Mob(3)),
            "an invulnerable mob"
        );
    });
    // Nobody else on the warden's team: the same two are targetable.
    let ran = ran
        && with_test_world(&others, |w, types| {
            let warden = warden_mob(types, 1);
            let mut w = w.clone();
            w.player = Some(player);
            w.teams = Arc::new(alone.clone());
            assert!(can_target(&w, warden.id, Who::Player), "a stranger");
            assert!(can_target(&w, warden.id, Who::Mob(2)), "a stranger mob");
            assert!(
                !can_target(&w, warden.id, Who::Mob(3)),
                "an invulnerable mob"
            );
        });
    // `Entity.isInvulnerable()` is the permanent flag or the temporary
    // window, not the player's invulnerable ability (`Player` does not
    // override it): an ability-only invulnerable player stays targetable,
    // an entity-invulnerable one is refused.
    let ran = ran
        && with_test_world(&[], |w, types| {
            let warden = warden_mob(types, 1);
            let mut w = w.clone();
            let mut ability_only = test_player(Vec3::new(0.5, 64.0, 2.5));
            ability_only.invulnerable = true;
            w.player = Some(ability_only.clone());
            assert!(
                can_target(&w, warden.id, Who::Player),
                "a player with only the invulnerable ability"
            );
            let mut entity_invulnerable = ability_only;
            entity_invulnerable.entity_invulnerable = true;
            w.player = Some(entity_invulnerable);
            assert!(
                !can_target(&w, warden.id, Who::Player),
                "an entity-invulnerable player"
            );
        });
    assert!(ran, "vanilla data is missing");
}

/// `Warden.VibrationUser.canReceiveVibration` through `isAlliedTo`: a team
/// mate's vibration is not one the warden hears, so it never angers at it.
#[test]
#[ignore = "daily"]
fn an_allied_vibration_is_not_heard() {
    let mut board = Scoreboard::default();
    board.add_team("t");
    board.add_to_team(&uuid_text(WARDEN_UUID), "t");
    board.add_to_team(&uuid_text(ZOMBIE_UUID), "t");
    let team_of = |uuid| board.players_team(&uuid_text(uuid)).expect("on team t");
    let teams = Teams {
        player: board.players_team("Steve"),
        mobs: HashMap::from([(1, team_of(WARDEN_UUID)), (2, team_of(ZOMBIE_UUID))]),
    };
    let ran = with_test_world(&[], |w, types| {
        let m = warden_mob(types, 1);
        let ctx = Context {
            source: Some(Who::Mob(2).into()),
            living: true,
            targetable: true,
            ..Context::default()
        };
        let ally = warden_brain::heard_by(ctx, &teams, m.id, true);
        assert!(!ally.targetable, "the team mate is not one it may target");
        assert!(
            !can_receive_vibration(&m, None, [0, 64, 0], &ally),
            "an ally is unheard"
        );
        let stranger = warden_brain::heard_by(ctx, &w.teams, m.id, true);
        assert!(stranger.targetable);
        assert!(
            can_receive_vibration(&m, None, [0, 64, 0], &stranger),
            "a stranger is heard"
        );
        // A source on no team at all: `teams_allied` needs both sides.
        let none = warden_brain::heard_by(ctx, &Teams::default(), m.id, true);
        assert!(can_receive_vibration(&m, None, [0, 64, 0], &none));
    });
    assert!(ran, "vanilla data is missing");
}

/// The border halves of `Warden.canTargetEntity` and
/// `Warden.VibrationUser.canReceiveVibration`, and of
/// `WardenAi.setDisturbanceLocation`: a size-4 border at the origin holds
/// x/z in [-2, 2), so the player at x=10 is outside it and the one at the
/// origin inside. A living source with no player or mob actor (an armor
/// stand) is never targetable.
#[test]
#[ignore = "daily"]
fn the_warden_ignores_what_lies_outside_the_border() {
    let border = horizon_core::geometry::border::BorderGeometry::new([0.0, 0.0], 4.0, 100)
        .expect("a stationary border");
    let ran = with_test_world(&[], |w, types| {
        let mut m = warden_mob(types, 1);
        let mut w = w.clone();
        w.border = Some(&border);
        // Inside: targetable, heard, and a disturbance is remembered.
        w.player = Some(test_player(Vec3::new(0.5, 64.0, 0.5)));
        assert!(can_target(&w, m.id, Who::Player), "inside the border");
        let ctx = Context::default();
        assert!(
            can_receive_vibration(&m, Some(&border), [0, 64, 0], &ctx),
            "a vibration inside the border"
        );
        warden_brain::set_disturbance(&mut m, &w, [0, 64, 0]);
        assert!(
            warden_brain::mem(&mut m).disturbance_location.present(),
            "an inside disturbance is remembered"
        );
        warden_brain::mem(&mut m).disturbance_location.clear();
        // Outside: none of the three.
        w.player = Some(test_player(Vec3::new(10.5, 64.0, 0.5)));
        assert!(!can_target(&w, m.id, Who::Player), "outside the border");
        assert!(
            !can_receive_vibration(&m, Some(&border), [10, 64, 0], &ctx),
            "a vibration outside the border"
        );
        warden_brain::set_disturbance(&mut m, &w, [10, 64, 0]);
        assert!(
            !warden_brain::mem(&mut m).disturbance_location.present(),
            "an outside disturbance is forgotten"
        );
        // `canTargetEntity` on the source, as `heard_by` reads it: a box
        // outside the border, and a stand (no actor), are unheard.
        let living = Context {
            source: Some(Who::Mob(2).into()),
            living: true,
            targetable: true,
            ..Context::default()
        };
        assert!(
            !warden_brain::heard_by(living, &w.teams, m.id, false).targetable,
            "a source outside the border"
        );
        let stand = Context {
            source: Some(horizon_client_core::who::EventSource::Entity(9)),
            living: true,
            targetable: true,
            ..Context::default()
        };
        assert!(
            !warden_brain::heard_by(stand, &w.teams, m.id, true).targetable,
            "an armor stand"
        );
        assert!(
            warden_brain::heard_by(living, &w.teams, m.id, true).targetable,
            "a stranger inside the border"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `Warden.getTarget` (`Mob.getTargetFromBrain` via `asValidTarget`): a
/// stored attack target `canTargetEntity` refuses - here an invulnerable
/// zombie - reads as `None`, and the failed read leaves the memory slot
/// untouched (only `StopAttackingIfTargetInvalid` erases it).
/// `getAngerLevel` asks that validated target, so it falls back to the
/// highest anger rather than the refused target's own.
#[test]
#[ignore = "daily"]
fn an_invulnerable_stored_target_reads_as_none_and_the_slot_survives() {
    let others = [zombie(2, true), zombie(3, false)];
    let ran = with_test_world(&others, |w, types| {
        let mut m = warden_mob(types, 1);
        warden_brain::mem(&mut m).attack_target.set(Who::Mob(3));
        assert_eq!(
            valid_brain_target(&m, w),
            Some(Who::Mob(3)),
            "a targetable stored target"
        );
        warden_brain::mem(&mut m).attack_target.set(Who::Mob(2));
        assert_eq!(
            valid_brain_target(&m, w),
            None,
            "an invulnerable stored target"
        );
        assert_eq!(
            brain_target(&m),
            Some(Who::Mob(2)),
            "the refused read keeps the stored target"
        );
        assert!(warden_brain::mem(&mut m).attack_target.present());
        // The refused target carries little anger; another suspect carries
        // enough to be angry. `getAngerLevel` reads the validated target,
        // so it falls back to that highest anger, keeping the slot intact.
        let anger = m.extra.warden.as_mut().unwrap();
        anger.anger.increase(Who::Mob(2), 10);
        anger.anger.increase(Who::Mob(3), 90);
        assert_eq!(
            anger_level(&m),
            AngerLevel::Calm,
            "the raw stored target's own anger"
        );
        assert_eq!(
            anger_level_in(&m, w),
            AngerLevel::Angry,
            "the highest anger, the validated target being none"
        );
        assert_eq!(brain_target(&m), Some(Who::Mob(2)));
    });
    assert!(ran, "vanilla data is missing");
}
