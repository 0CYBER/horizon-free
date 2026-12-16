//! Two players in a mob's tick: vanilla's player queries scan every player of
//! the level (`EntityGetter.getNearestPlayer`, `level.players()`), not the
//! one the mob ticks start the tick with.
use super::PlayerKey;
use crate::mobs::goals::{Cx, Goal, LookAtPlayer, NearestTarget, Tempt};
use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
use crate::mobs::world::{test_player, with_test_world};
use crate::mobs::{Mob, MobEvent, MobTypes, MobWorld, PlayerView, Who};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// The player the tick starts with, and another one, B, on connection 7.
const A: u32 = 100;
const B: u32 = 200;

fn player(x: f64) -> PlayerView {
    test_player(Vec3::new(x, 64.0, 0.5))
}

/// Runs `f` with a level holding `a` (the tick's player) and `b`, and
/// asserts the vanilla data is there.
fn with_two_players(
    a: PlayerView,
    b: PlayerView,
    f: impl FnOnce(&MobWorld<'_>, &MobTypes, &PlayerSelection),
) {
    let (mut a, mut b) = (a, b);
    a.uuid = [0, 0, 0, 1];
    b.uuid = [0, 0, 0, 2];
    let selection = PlayerSelection::new(
        vec![
            TickPlayer {
                entity_id: A,
                connection: None,
                view: a.clone(),
            },
            TickPlayer {
                entity_id: B,
                connection: Some(7),
                view: b,
            },
        ],
        Some(A),
    )
    .unwrap();
    assert!(with_test_world(&[], |w, types| {
        let mut world = w.clone();
        world.player = Some(a);
        world.player_identity = Some(([0, 0, 0, 1], A));
        world.player_selection = Some(&selection);
        f(&world, types, &selection)
    }));
}

fn mob(types: &MobTypes, id: &str) -> Mob {
    Mob::new(
        1,
        Arc::new(types.types[id].clone()),
        Vec3::new(0.5, 64.0, 0.5),
        0.0,
    )
}

fn selected(selection: &PlayerSelection) -> Option<u32> {
    selection.selected().map(|p| p.entity_id)
}

/// Whether the tick's player became B (`MobWorld::see_player`'s marker).
fn sees_b(events: &[MobEvent]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, MobEvent::SeePlayer { conn: Some(7) }))
}

/// Runs `f` with a goal context over `w`.
fn in_cx<R>(w: &MobWorld<'_>, events: &mut Vec<MobEvent>, f: impl FnOnce(&mut Cx) -> R) -> R {
    let mut lr = crate::health::TestLevel::new(0);
    let mut cx = Cx {
        w,
        level: &mut lr.level(),
        events,
    };
    f(&mut cx)
}

/// `getNearestPlayer` tests each player in turn, nearest first and as the
/// tick's player; the tick's player and its line-of-sight entry stay.
#[test]
#[ignore = "daily"]
fn the_nearest_player_is_tested_as_that_player_and_the_tick_keeps_its_own() {
    let mut a = player(2.5);
    a.creative = true;
    with_two_players(a, player(5.5), |w, types, selection| {
        let mut m = mob(types, "minecraft:zombie");
        m.ai.seen_cache.push((Who::Player, true));
        let mut tested = Vec::new();
        let found = w.nearest_player(&mut m, Vec3::new(0.5, 64.0, 0.5), |m, w| {
            tested.push(w.selected_key());
            if w.selected_key() == Some(PlayerKey(Some(B))) {
                // B's sight, cached while B is tested.
                m.ai.seen_cache.retain(|(who, _)| *who != Who::Player);
                m.ai.seen_cache.push((Who::Player, false));
            }
            w.selected_player().is_some_and(|p| !p.creative)
        });
        assert_eq!(found, Some(PlayerKey(Some(B))));
        assert_eq!(tested, [Some(PlayerKey(Some(A))), Some(PlayerKey(Some(B)))]);
        assert_eq!(selected(selection), Some(A));
        assert!(!selection.has_switched());
        assert_eq!(m.ai.seen_cache, [(Who::Player, true)], "A's sight is kept");
    });
}

/// `NearestAttackableTargetGoal(Player.class)`: a creative player nearer
/// than a survival one leaves the survival one the target, and they become
/// the tick's player.
#[test]
#[ignore = "daily"]
fn a_zombie_targets_the_survival_player_past_a_nearer_creative_one() {
    let mut a = player(2.5);
    a.creative = true;
    with_two_players(a, player(5.5), |w, types, selection| {
        let mut m = mob(types, "minecraft:zombie");
        let mut goal = NearestTarget::player(false).interval(1);
        let mut events = Vec::new();
        let used = in_cx(w, &mut events, |cx| {
            let used = goal.can_use(&mut m, cx);
            if used {
                goal.start(&mut m, cx);
            }
            used
        });
        assert!(used);
        assert_eq!(m.ai.target, Some(Who::Player));
        assert_eq!(selected(selection), Some(B));
        assert!(sees_b(&events));
    });
}

/// A mob bound to its tick's player (an owner, a lead's holder, an attacker:
/// `lan_mobs::player_for`) is not handed to another one by its goals.
#[test]
#[ignore = "daily"]
fn a_mob_bound_to_its_player_does_not_target_another() {
    let mut a = player(2.5);
    a.creative = true;
    with_two_players(a, player(5.5), |w, types, selection| {
        selection.reset(A, true);
        let mut m = mob(types, "minecraft:zombie");
        let mut goal = NearestTarget::player(false).interval(1);
        let mut events = Vec::new();
        assert!(!in_cx(w, &mut events, |cx| goal.can_use(&mut m, cx)));
        assert_eq!(selected(selection), Some(A));
        assert!(events.is_empty());
    });
}

/// `TemptGoal`: the nearest player holding the food tempts, while the
/// tick's player stays (the goal only follows them).
#[test]
#[ignore = "daily"]
fn a_cow_is_tempted_by_the_player_holding_wheat() {
    let mut b = player(4.5);
    b.main_hand = Some("minecraft:wheat".into());
    with_two_players(player(2.5), b, |w, types, selection| {
        let mut m = mob(types, "minecraft:cow");
        let mut goal = Tempt::new(1.25, Arc::from(vec!["minecraft:wheat".to_string()]), false);
        let mut events = Vec::new();
        assert!(in_cx(w, &mut events, |cx| goal.can_use(&mut m, cx)));
        assert_eq!(selected(selection), Some(A));
    });
}

/// `TemptingSensor.doTick`'s passenger filter is per player
/// (`!body.hasPassenger(player)`): a player on foot tempts an animal another
/// player rides, and the rider does not tempt it.
#[test]
#[ignore = "daily"]
fn a_player_on_foot_tempts_an_animal_another_player_rides() {
    let mut a = player(1.5);
    a.main_hand = Some("minecraft:wheat".into());
    a.riding_vehicle = Some(1);
    let mut b = player(3.5);
    b.main_hand = Some("minecraft:wheat".into());
    with_two_players(a, b, |w, types, _selection| {
        let mut m = mob(types, "minecraft:cow");
        m.extra.rider = Some(A);
        assert!(
            !w.as_player(&mut m, PlayerKey(Some(A)), |m, w| {
                crate::mobs::animal_brain::tempts(m, w)
            }),
            "the rider does not tempt"
        );
        assert!(
            w.as_player(&mut m, PlayerKey(Some(B)), |m, w| {
                crate::mobs::animal_brain::tempts(m, w)
            }),
            "on foot beside it does"
        );
    });
}

/// `LookAtPlayerGoal`: the nearest player in range is looked at, whichever
/// one the tick started with.
#[test]
#[ignore = "daily"]
fn a_mob_looks_at_the_player_in_range() {
    with_two_players(player(30.5), player(3.5), |w, types, _| {
        let mut m = mob(types, "minecraft:cow");
        let mut goal = LookAtPlayer::new(8.0).probability(1.0);
        let mut events = Vec::new();
        assert!(in_cx(w, &mut events, |cx| goal.can_use(&mut m, cx)));
    });
}

/// `Pufferfish.PufflateGoal`: any player beside it puffs it up.
#[test]
#[ignore = "daily"]
fn a_pufferfish_puffs_up_at_any_player_beside_it() {
    with_two_players(player(30.5), player(1.5), |w, types, _| {
        let mut m = mob(types, "minecraft:pufferfish");
        let mut events = Vec::new();
        assert!(in_cx(w, &mut events, |cx| {
            crate::mobs::aquatic::PufferfishPuff.can_use(&mut m, cx)
        }));
    });
}

/// `HappyGhast.scanPlayerAboveGhast`: a player standing on top counts while
/// another one rides it.
#[test]
#[ignore = "daily"]
fn a_happy_ghast_sees_the_player_on_top_beside_its_rider() {
    let mut a = player(0.5);
    a.riding_vehicle = Some(1);
    let b = test_player(Vec3::new(0.5, 68.0, 0.5));
    with_two_players(a, b, |w, types, _| {
        let m = mob(types, "minecraft:happy_ghast");
        assert!(crate::mobs::happy_ghast::player_above(&m, w));
    });
}

/// `PlayerSensor`: the nearest visible player that can be attacked is the
/// brain's attackable player, and the tick's player for its next ticks; a
/// brain that doesn't fight remembers the nearest visible one.
#[test]
#[ignore = "daily"]
fn the_player_sensor_remembers_the_attackable_player() {
    let mut a = player(2.5);
    a.creative = true;
    with_two_players(a, player(5.5), |w, types, selection| {
        let attackable =
            |_: &mut Mob, w: &MobWorld| w.selected_player().is_some_and(|p| !p.creative);
        let mut m = mob(types, "minecraft:piglin");
        let mut events = Vec::new();
        let seen = w.sense_players(&mut m, 16.0, false, &mut events, |_, _| true, attackable);
        assert!(seen.near && seen.visible && !seen.attackable);
        assert_eq!(selected(selection), Some(A), "nearest visible: A");
        let seen = w.sense_players(&mut m, 16.0, true, &mut events, |_, _| true, attackable);
        assert!(seen.near && seen.visible && seen.attackable);
        assert_eq!(selected(selection), Some(B), "attackable: B");
        assert!(sees_b(&events));
        assert!(
            m.ai.player_hold > m.age as i32,
            "the choice holds into the next ticks (`lan_mobs::player_for` keeps the mob on B)"
        );
    });
}

/// `lastHurtByPlayer`: an event for the player who hurt a mob goes to that
/// player's connection, not to the tick's player.
#[test]
#[ignore = "daily"]
fn an_event_for_the_player_who_hurt_a_mob_reaches_them() {
    let mut a = player(2.5);
    let mut b = player(5.5);
    (a.uuid, b.uuid) = ([0, 0, 0, 1], [0, 0, 0, 2]);
    let selection = PlayerSelection::new(
        vec![
            TickPlayer {
                entity_id: A,
                connection: None,
                view: a.clone(),
            },
            TickPlayer {
                entity_id: B,
                connection: Some(7),
                view: b,
            },
        ],
        Some(A),
    )
    .unwrap()
    .with_credits(vec![(5, B)]);
    assert!(with_test_world(&[], |w, _| {
        let mut world = w.clone();
        world.player = Some(a);
        world.player_selection = Some(&selection);
        let killer = world.hurt_by_player(5);
        assert_eq!(killer, Some(PlayerKey(Some(B))));
        assert_eq!(world.hurt_by_player(6), None, "nobody hurt mob 6");
        let event =
            world.route_to_player(killer.unwrap(), MobEvent::AxolotlSupportPlayer { mob: 9 });
        assert!(matches!(
            event,
            MobEvent::ForPlayer { conn: Some(7), ref event }
                if matches!(**event, MobEvent::AxolotlSupportPlayer { mob: 9 })
        ));
    }));
}
