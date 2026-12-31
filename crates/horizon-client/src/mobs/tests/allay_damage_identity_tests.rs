use super::*;

const ACTUAL: [i32; 4] = [101, 102, 103, 104];
const OTHER: [i32; 4] = [10, 20, 30, 40];

fn allay(liked: Option<[i32; 4]>) -> Mob {
    let mut kind = (*super::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:allay".into();
    kind.species = Species::Allay;
    kind.max_health = 20.0;
    let mut m = Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
    m.extra.tame = liked.is_some();
    m.extra.owner = liked;
    m
}

#[test]
fn verified_player_damage_compares_live_liked_uuid() {
    let mut test_level = crate::health::TestLevel::new(0);
    let attack = crate::health::Attack {
        attacker: 7,
        player_uuid: Some(ACTUAL),
        ..Default::default()
    };
    let mut level = test_level.level().attacked_by(&attack);
    for liked in [Some(ACTUAL), Some(OTHER), None] {
        let mut m = allay(liked);
        let accepted = m.damage(&mut level, 2.0, Damage::player([0.0; 3]));
        assert_eq!(accepted, liked != Some(ACTUAL), "liked={liked:?}");
        assert_eq!(m.health, if accepted { 18.0 } else { 20.0 });
        assert_eq!(m.hurt_time, if accepted { 10 } else { 0 });
        assert_eq!(m.extra.owner, liked);
    }
    // A UUID context alone must not turn a source without a player into its liked player.
    let mut m = allay(Some(ACTUAL));
    assert!(m.damage(&mut level, 2.0, Damage::of(DamageKind::Generic)));
    assert_eq!(m.health, 18.0);
}

#[test]
fn unverified_player_identity_never_matches_the_liked_player() {
    let mut test_level = crate::health::TestLevel::new(0);
    let mut level = test_level.level();
    for liked in [Some(ACTUAL), Some(OTHER), None] {
        let mut m = allay(liked);
        assert!(m.damage(&mut level, 2.0, Damage::player([0.0; 3])));
        assert_eq!(m.health, 18.0);
        // A projectile without a verified player cannot match a liked UUID either.
        let mut m = allay(liked);
        let arrow = Damage {
            kind: DamageKind::Arrow,
            ..Damage::player([0.0; 3])
        };
        assert!(m.damage_projectile(&mut level, 2.0, arrow, None, [1.0, 0.0]));
        assert_eq!(m.health, 18.0);
        assert!(m.projectile_motion.is_none());
    }
    let mut m = allay(Some(ACTUAL));
    assert!(m.damage(&mut level, 2.0, Damage::of(DamageKind::Generic)));
}
