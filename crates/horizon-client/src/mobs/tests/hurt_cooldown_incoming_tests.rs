use super::*;

fn mob(species: Species) -> Mob {
    let mut kind = (*sensor_scan_tests::kind()).clone();
    kind.species = species;
    let mut m = Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
    m.attrs.max_health = 40.0;
    m.health = 40.0;
    m
}

#[test]
fn full_resistance_keeps_the_incoming_amounts_and_takes_a_stronger_hit() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = mob(Species::Pig);
    m.extra
        .effects
        .push(StoredEffect::new("minecraft:resistance", 600, 4));
    assert!(m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
    assert_eq!((m.health, m.invulnerable, m.last_hurt), (40.0, 20, 1.0));
    assert!(!m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
    assert!(m.damage(level, 2.0, Damage::of(DamageKind::Generic)));
    assert_eq!((m.health, m.invulnerable, m.last_hurt), (40.0, 20, 2.0));
    assert!(!m.damage(level, 1.5, Damage::of(DamageKind::Generic)));
    assert_eq!(m.last_hurt, 2.0);
}

#[test]
fn the_armor_effectiveness_callback_runs_only_for_accepted_hits() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = mob(Species::Pig);
    // This damage-boundary fixture supplies effective armor directly;
    // equipment attributes are normally prepared by the equipment tick.
    Arc::make_mut(&mut m.kind).armor = 6.0;
    let mut calls = 0;
    let mut breach = |f: f32, _: &mut LegacyRandom| {
        calls += 1;
        f
    };
    assert!(m.damage_with(
        level,
        4.0,
        Damage::of(DamageKind::Cactus),
        Some(&mut breach)
    ));
    assert!(!m.damage_with(
        level,
        4.0,
        Damage::of(DamageKind::Cactus),
        Some(&mut breach)
    ));
    assert!(m.damage_with(
        level,
        8.0,
        Damage::of(DamageKind::Cactus),
        Some(&mut breach)
    ));
    assert_eq!(calls, 2);
    assert_eq!(m.last_hurt, 8.0);
}

#[test]
fn absorption_soaks_the_accepted_difference() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = mob(Species::Pig);
    // Absorption I gives max_absorption 4, so the 1.5 remainder is valid.
    m.add_effect("absorption", 600, 0);
    m.absorption = 1.5;
    assert!(m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
    assert_eq!((m.health, m.absorption), (40.0, 0.5));
    // 3 after 1: the difference 2, the last 0.5 absorption first.
    assert!(m.damage(level, 3.0, Damage::of(DamageKind::Generic)));
    assert_eq!((m.health, m.absorption, m.last_hurt), (38.5, 0.0, 3.0));
}

#[test]
fn a_horse_armor_wears_by_the_accepted_difference() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = mob(Species::Horse);
    m.extra.set_body(Some("minecraft:iron_horse_armor".into()));
    assert!(m.damage(level, 4.0, Damage::of(DamageKind::Cactus)));
    assert!(m.damage(level, 8.0, Damage::of(DamageKind::Cactus)));
    let worn: Vec<f32> = m
        .outbox
        .iter()
        .filter_map(|e| match e {
            MobEvent::ArmorHurt { amount, .. } => Some(*amount),
            _ => None,
        })
        .collect();
    assert_eq!(worn, [4.0, 4.0]);
}
