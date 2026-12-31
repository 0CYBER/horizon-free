use super::*;

fn pig() -> Mob {
    let mut kind = super::sensor_scan_tests::kind();
    let def = Arc::make_mut(&mut kind);
    def.id = "minecraft:pig".into();
    def.species = Species::Pig;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

#[test]
fn fire_resistance_rejects_fire_before_health_and_hurt_cooldown() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    for kind in [
        DamageKind::Campfire,
        DamageKind::Fireball,
        DamageKind::HotFloor,
        DamageKind::InFire,
        DamageKind::Lava,
        DamageKind::OnFire,
        DamageKind::SulfurCubeHot,
    ] {
        let mut mob = pig();
        mob.add_effect("minecraft:fire_resistance", -1, 0);
        assert!(!mob.damage(level, 1.0, Damage::of(kind)), "{kind:?}");
        assert_eq!(mob.health, 10.0, "{kind:?}");
        assert_eq!(
            (mob.hurt_time, mob.invulnerable, mob.last_hurt),
            (0, 0, 0.0)
        );
        assert!(mob.last_damage.is_none());
        assert!(mob.outbox.is_empty());
        // A refused fire hit must not prevent the next ordinary hit.
        assert!(mob.damage(level, 1.0, Damage::of(DamageKind::Cactus)));
        assert_eq!(mob.health, 9.0);

        let mut bare = pig();
        assert!(bare.damage(level, 1.0, Damage::of(kind)));
        assert_eq!(bare.health, 9.0);
        assert!(
            !bare.damage(level, 1.0, Damage::of(kind)),
            "equal hit during cooldown"
        );
        assert!(
            bare.damage(level, 2.0, Damage::of(kind)),
            "stronger hit during cooldown"
        );
        assert_eq!(bare.health, 8.0);

        let mut resistant = pig();
        resistant.add_effect("minecraft:resistance", -1, 0);
        assert!(resistant.damage(level, 1.0, Damage::of(kind)));
        assert_eq!(resistant.health, 9.2);

        let mut invulnerable = pig();
        invulnerable.invulnerable_flag = true;
        assert!(!invulnerable.damage(level, 1.0, Damage::of(kind)));
        assert_eq!(invulnerable.health, 10.0);
    }
}

#[test]
fn species_hurt_callbacks_still_run_before_the_living_fire_guard() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut mob = pig();
    let kind = Arc::make_mut(&mut mob.kind);
    kind.id = "minecraft:bat".into();
    kind.species = Species::Bat;
    bat::set_resting(&mut mob, true);
    mob.add_effect("minecraft:fire_resistance", -1, 0);
    assert!(!mob.damage(level, 1.0, Damage::of(DamageKind::InFire)));
    assert!(!bat::resting(&mob));
    assert_eq!(mob.health, 10.0);
    assert_eq!(mob.invulnerable, 0);
}

#[test]
fn reflected_ghast_fireball_still_reports_success_when_fire_resistance_refuses_health_damage() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut mob = pig();
    let kind = Arc::make_mut(&mut mob.kind);
    kind.id = "minecraft:ghast".into();
    kind.species = Species::Ghast;
    kind.flags.fire_immune = true;
    mob.add_effect("minecraft:fire_resistance", -1, 0);
    let source = Damage {
        kind: DamageKind::Fireball,
        attacker: Some(Who::Player),
        from: None,
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    };
    let attack = crate::health::Attack {
        attacker: 7,
        projectile: Some(12),
        projectile_is_large_fireball: true,
        ..Default::default()
    };
    assert!(mob.damage_projectile(
        &mut level.reborrow().attacked_by(&attack),
        1.0,
        source,
        None,
        [0.0, 0.0]
    ));
    assert_eq!(mob.health, 10.0);
    assert_eq!(mob.invulnerable, 0);
}

#[test]
fn only_a_large_fireball_direct_and_player_cause_reflect_regardless_of_damage_type() {
    let mut fixture = crate::health::TestLevel::new(0);
    let named = DamageKind::Named(NamedDamage::new("test:impact", 0));
    for (kind, direct, cause, expected_health) in [
        (DamageKind::PlayerAttack, 7, Who::Player, 9.0),
        (DamageKind::Explosion, 13, Who::Player, 9.0),
        (DamageKind::Explosion, 12, Who::Player, 0.0),
        (named, 12, Who::Mob(8), 9.0),
        (named, 12, Who::Player, 0.0),
    ] {
        let mut mob = pig();
        let ty = Arc::make_mut(&mut mob.kind);
        ty.id = "minecraft:ghast".into();
        ty.species = Species::Ghast;
        ty.flags.fire_immune = true;
        let attack = crate::health::Attack {
            attacker: if cause == Who::Player { 7 } else { 8 },
            living_cause: Some(cause),
            projectile: Some(12),
            projectile_is_large_fireball: true,
            direct: Some(direct),
            ..Default::default()
        };
        assert!(mob.damage(
            &mut fixture.level().attacked_by(&attack),
            1.0,
            Damage::of(kind)
        ));
        assert_eq!(mob.health, expected_health, "{kind:?} from {cause:?}");
    }
}

/// `Ghast.hurtServer` reflects only a direct `LargeFireball` hit: the
/// same `fireball` kind from a small fireball is refused by its fire
/// immunity (source kind preserved either way), and the large one's
/// reflection deals 1000.
#[test]
fn a_small_fireball_source_does_not_reflect_off_a_ghast() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut mob = pig();
    let kind = Arc::make_mut(&mut mob.kind);
    kind.id = "minecraft:ghast".into();
    kind.species = Species::Ghast;
    kind.flags.fire_immune = true;
    let source = Damage {
        kind: DamageKind::Fireball,
        attacker: Some(Who::Player),
        from: None,
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    };
    let mut attack = crate::health::Attack {
        attacker: 7,
        projectile: Some(12),
        ..Default::default()
    };
    assert!(!mob.damage_projectile(
        &mut level.reborrow().attacked_by(&attack),
        5.0,
        source,
        None,
        [0.0, 0.0]
    ));
    assert!(mob.alive());
    assert_eq!(mob.health, 10.0);
    attack.projectile_is_large_fireball = true;
    assert!(mob.damage_projectile(
        &mut level.reborrow().attacked_by(&attack),
        5.0,
        source,
        None,
        [0.0, 0.0]
    ));
    assert!(!mob.alive(), "the reflected large fireball deals 1000");
}
