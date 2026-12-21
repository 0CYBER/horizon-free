use super::*;
use crate::mobs::DamageKind;

/// `Entity.playSound` checks `isSilent`: a `Silent:1b` warden summoned
/// out of the ground still growled (#8835).
#[test]
fn a_silent_warden_climbs_out_without_a_sound() {
    let sounds = |silent| {
        let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        register(&mut m);
        m.silent = silent;
        let mut events = Vec::new();
        finalize(&mut m, true, &mut events);
        events
            .iter()
            .filter(|e| matches!(e, MobEvent::Sound(..)))
            .count()
    };
    assert_eq!(sounds(false), 1);
    assert_eq!(sounds(true), 0);
}

/// `Warden.hurtServer`'s `source.isDirect()`: a thrown trident's causing
/// entity (its owner) is not its direct one, so the hit is not direct.
#[test]
fn a_trident_projectile_hit_is_not_direct() {
    let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
    register(&mut m);
    let attack = Attack {
        projectile: Some(2),
        projectile_is_arrow: true,
        ..Default::default()
    };
    let source = Damage {
        kind: DamageKind::Trident,
        attacker: Some(Who::Mob(1)),
        ..Damage::of(DamageKind::Trident)
    };
    hurt(&mut m, &source, &attack);
    let st = m.extra.warden.as_ref().expect("a warden's state");
    assert_eq!(st.hurt_by, [(Who::Mob(1), false, None)]);
}

/// `/damage ... minecraft:trident by @s` makes the player both the direct
/// and the causing entity, so the far warden targets them at once.
#[test]
fn a_command_trident_hit_by_its_own_player_is_direct() {
    let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
    register(&mut m);
    let attack = Attack {
        attacker: 1,
        direct: Some(1),
        ..Default::default()
    };
    let source = Damage {
        kind: DamageKind::Trident,
        attacker: Some(Who::Player),
        ..Damage::of(DamageKind::Trident)
    };
    hurt(&mut m, &source, &attack);
    let st = m.extra.warden.as_ref().expect("a warden's state");
    assert_eq!(st.hurt_by, [(Who::Player, true, None)]);
}

/// `Warden.hurtServer` targets its attacker at once from any range only
/// for `DamageSource.isDirect`: a firework, a thrown potion, a llama's
/// spit and a blast of a TNT someone lit come through another entity, so
/// a far attacker is roared at first (#20736).
#[test]
fn only_a_direct_hit_is_recorded_as_direct() {
    use crate::mobs::DamageKind;
    let at = [0.0, 0.0, 10.0];
    let blast = Damage {
        kind: DamageKind::Explosion,
        attacker: Some(Who::Player),
        from: Some(at),
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    };
    let spit = Damage {
        kind: DamageKind::Spit,
        ..Damage::mob(2, at)
    };
    let cases = [
        ("melee", Damage::player(at), false, true),
        (
            "arrow",
            Damage {
                kind: DamageKind::Arrow,
                ..Damage::player(at)
            },
            false,
            false,
        ),
        (
            "firework",
            Damage::fireworks(Some(Who::Player), at),
            false,
            false,
        ),
        (
            "splash potion",
            Damage::indirect_magic(Some(Who::Player), at),
            false,
            false,
        ),
        ("spit", spit, false, false),
        (
            "creeper's own blast",
            Damage {
                attacker: Some(Who::Mob(2)),
                ..blast
            },
            false,
            true,
        ),
        ("lit TNT's blast", blast, true, false),
    ];
    for (what, source, tnt, direct) in cases {
        let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        register(&mut m);
        let attack = Attack {
            attacker: 7,
            projectile: (!direct && !tnt).then_some(3),
            direct: (source.kind == DamageKind::Explosion).then_some(if tnt { 4 } else { 2 }),
            ..Default::default()
        };
        hurt(&mut m, &source, &attack);
        let st = m.extra.warden.as_ref().unwrap();
        assert_eq!(
            st.hurt_by,
            [(source.attacker.unwrap(), direct, None)],
            "{what}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn hurt_angers_the_cause_but_only_direct_or_close_hits_skip_the_roar() {
    let cow = Mob::new(
        9,
        crate::mobs::sensor_scan_tests::kind(),
        Vec3::new(9.0, 0.0, 0.0),
        0.0,
    );
    let others = [cow.seen(None, &crate::items::Items::empty())];
    assert!(crate::mobs::world::with_test_world(
        &others,
        |world, types| {
            let mut world = world.clone();
            world.player = Some(crate::mobs::world::test_player(Vec3::new(10.0, 0.0, 0.0)));
            let kind = std::sync::Arc::new(types.types["minecraft:warden"].clone());
            let named = DamageKind::Named(crate::mobs::NamedDamage::new("test:impact", 0));
            for (cause, damage, direct, projectile, target) in [
                (Who::Mob(9), DamageKind::MobAttack, None, None, true),
                (Who::Player, DamageKind::Arrow, None, Some(12), false),
                (Who::Mob(9), DamageKind::Explosion, Some(9), None, true),
                (Who::Mob(9), DamageKind::Explosion, Some(20), None, false),
                (Who::Player, named, Some(9), None, false),
                (Who::Player, named, Some(7), None, true),
            ] {
                let mut m = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
                register(&mut m);
                let away = [1, 2, 3, 4];
                m.extra.warden.as_mut().unwrap().anger = AngerManagement::from_saved([(away, 35)]);
                let attack = Attack {
                    attacker: if cause == Who::Player { 7 } else { 9 },
                    living_cause: direct.map(|_| cause),
                    direct,
                    projectile,
                    ..Default::default()
                };
                let source = Damage {
                    attacker: direct.is_none().then_some(cause),
                    ..Damage::of(damage)
                };
                let mut level = crate::health::TestLevel::new(0);
                assert!(m.damage(&mut level.level().attacked_by(&attack), 1.0, source));
                handle_hurt(&mut m, &world, &mut Vec::new());
                let state = m.extra.warden.as_ref().unwrap();
                assert_eq!(state.anger.suspects(), &[cause]);
                assert_eq!(state.anger.anger_of(cause), 100);
                assert_eq!(state.target(), target.then_some(cause), "{source:?}");
                assert_eq!(state.anger.unloaded().next(), Some((away, 35)));
                if !target {
                    // The same indirect hit inside five blocks sets a target,
                    // even though the living damage cooldown refuses it.
                    m.position = Vec3::new(7.0, 0.0, 0.0);
                    assert!(!m.damage(&mut level.level().attacked_by(&attack), 1.0, source));
                    handle_hurt(&mut m, &world, &mut Vec::new());
                    let state = m.extra.warden.as_ref().unwrap();
                    assert_eq!(state.target(), Some(cause));
                    assert_eq!(state.anger.anger_of(cause), 150);
                }
            }
        }
    ));
}

#[test]
#[ignore = "daily"]
fn a_departed_player_does_not_pass_queued_anger_to_a_bystander() {
    assert!(crate::mobs::world::with_test_world(&[], |world, types| {
        let mut world = world.clone();
        let mut selected = crate::mobs::world::test_player(Vec3::new(2.0, 0.0, 0.0));
        let (guest, host) = ([1; 4], [2; 4]);
        selected.uuid = guest;
        world.player = Some(selected);
        let kind = std::sync::Arc::new(types.types["minecraft:warden"].clone());
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        register(&mut m);
        let attack = Attack {
            attacker: 7,
            player_uuid: Some(guest),
            ..Default::default()
        };
        for _ in 0..2 {
            hurt(&mut m, &Damage::player([2.0, 0.0, 0.0]), &attack);
            handle_hurt(&mut m, &world, &mut Vec::new());
            world.player.as_mut().unwrap().uuid = host;
        }
        let state = m.extra.warden.as_ref().unwrap();
        assert_eq!(state.anger.anger_of(Who::Player), 0);
        assert_eq!(state.target(), None);
        assert_eq!(state.anger.unloaded().next(), Some((guest, 150)));
        world.player.as_mut().unwrap().uuid = guest;
        hurt(&mut m, &Damage::player([2.0, 0.0, 0.0]), &attack);
        handle_hurt(&mut m, &world, &mut Vec::new());
        let state = m.extra.warden.as_ref().unwrap();
        assert_eq!(state.anger.anger_of(Who::Player), 250);
        assert_eq!(state.anger.unloaded().next(), None);
    }));
}

#[test]
fn anger_levels_follow_the_thresholds() {
    assert_eq!(AngerLevel::by_anger(0), AngerLevel::Calm);
    assert_eq!(AngerLevel::by_anger(39), AngerLevel::Calm);
    assert_eq!(AngerLevel::by_anger(40), AngerLevel::Agitated);
    assert_eq!(AngerLevel::by_anger(79), AngerLevel::Agitated);
    assert_eq!(AngerLevel::by_anger(80), AngerLevel::Angry);
    assert!(AngerLevel::Angry.is_angry());
    assert_eq!(AngerLevel::Calm.ambient_sound(), "entity.warden.ambient");
    assert_eq!(
        AngerLevel::Agitated.listening_sound(),
        "entity.warden.listening_angry"
    );
}

#[test]
fn a_suspect_angered_again_before_its_lookup_keeps_its_saved_anger() {
    // `increaseAnger` on a new suspect adds what `angerByUuid` kept for it:
    // a reloaded warden angered at the player again before the first lookup
    // keeps both angers, not only the new one.
    let player = [5, 5, 5, 5];
    let mut a = AngerManagement::from_saved([(player, 95)]);
    assert_eq!(a.increase(Who::Player, 35), 35);
    a.tick(|_| true, |u| (u == player).then_some(Who::Player));
    // 35 + 95 = 130, then one anger tick calms it by one.
    assert_eq!(a.anger_of(Who::Player), 129);
    assert_eq!(a.unloaded().count(), 0);
    assert_eq!(a.suspects(), [Who::Player]);
}

#[test]
fn anger_accumulates_to_a_cap_and_decays_each_second() {
    let mut a = AngerManagement::default();
    assert_eq!(a.increase(Who::Player, 35), 35);
    assert_eq!(a.increase(Who::Player, 35), 70);
    assert_eq!(a.increase(Who::Player, 100), 150);
    assert_eq!(a.active_anger(None), 150);
    a.tick(|_| true, |_| None);
    assert_eq!(a.anger_of(Who::Player), 149);
    // An invalid suspect is forgotten.
    a.increase(Who::Mob(3), 10);
    a.tick(|w| w == Who::Player, |_| None);
    assert_eq!(a.anger_of(Who::Mob(3)), 0);
    assert_eq!(a.suspects(), &[Who::Player]);
    // Anger of one point is gone after the next second.
    let mut b = AngerManagement::default();
    b.increase(Who::Mob(1), 1);
    b.tick(|_| true, |_| None);
    assert!(b.suspects().is_empty());
}

#[test]
fn the_angriest_player_comes_first() {
    let mut a = AngerManagement::default();
    a.increase(Who::Mob(1), 90);
    a.increase(Who::Player, 50);
    a.increase(Who::Mob(2), 120);
    // Angry suspects first, the angrier mob before the weaker one...
    assert_eq!(a.suspects(), &[Who::Mob(2), Who::Mob(1), Who::Player]);
    // ...until the player is angry as well: players lead ties of level.
    a.increase(Who::Player, 40);
    assert_eq!(a.suspects()[0], Who::Player);
    assert_eq!(a.active_entity(|w| w != Who::Player), Some(Who::Mob(2)));
    assert_eq!(a.active_anger(Some(Who::Mob(1))), 90);
    assert_eq!(a.active_anger(Some(Who::Mob(9))), 0);
    a.clear(Who::Player);
    assert_eq!(a.suspects(), &[Who::Mob(2), Who::Mob(1)]);
    assert_eq!(a.active_anger(None), 120);
}

#[test]
fn a_single_suspect_sets_the_highest_anger() {
    let mut a = AngerManagement::default();
    a.increase(Who::Mob(5), 44);
    assert_eq!(a.active_anger(None), 44);
    a.clear(Who::Mob(5));
    assert_eq!(a.active_anger(None), 0);
}

#[test]
fn the_heart_beats_faster_when_angry() {
    assert_eq!(heart_beat_delay(0), 40);
    assert_eq!(heart_beat_delay(40), 25);
    assert_eq!(heart_beat_delay(80), 10);
    assert_eq!(heart_beat_delay(150), 10);
}

#[test]
fn the_pose_codes_round_trip() {
    for p in [
        Pose::Standing,
        Pose::Emerging,
        Pose::Digging,
        Pose::Roaring,
        Pose::Sniffing,
    ] {
        assert_eq!(Pose::from_code(p.code()), p);
    }
}
