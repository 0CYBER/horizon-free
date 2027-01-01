use super::*;

fn pig() -> Mob {
    let mut kind = super::sensor_scan_tests::kind();
    let def = Arc::make_mut(&mut kind);
    def.id = "minecraft:pig".into();
    def.species = Species::Pig;
    def.armor = 20.0;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}
fn fire(tags: u32) -> Damage {
    Damage::of(DamageKind::Named(NamedDamage::new(
        "example:fan_fire",
        NamedDamage::IS_FIRE | NamedDamage::BYPASSES_ARMOR | tags,
    )))
}
#[test]
fn named_fire_uses_normal_immunity_and_protection_without_becoming_on_fire() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut resistant = pig();
    resistant.add_effect("minecraft:fire_resistance", -1, 0);
    assert!(!resistant.damage(level, 2.0, fire(0)));
    assert_eq!((resistant.health, resistant.invulnerable), (10.0, 0));
    let mut immune = pig();
    Arc::make_mut(&mut immune.kind).flags.fire_immune = true;
    assert!(!immune.damage(level, 2.0, fire(0)));
    let mut bare = pig();
    assert!(bare.damage(level, 2.0, fire(0)));
    assert_eq!(bare.health, 8.0); // bypasses the 20 armor points
    assert!(bare.velocity.x != 0.0 || bare.velocity.z != 0.0);
    assert_eq!(bare.last_damage.unwrap().0.kind, fire(0).kind);
    let mut protected = pig();
    gear::set(
        &mut protected,
        gear::CHEST,
        vec![("minecraft:fire_protection".into(), 4)],
    );
    assert!(protected.damage(level, 2.0, fire(0)));
    assert!((protected.health - 8.64).abs() < 0.00001);
    let mut still = pig();
    assert!(still.damage(level, 2.0, fire(NamedDamage::NO_KNOCKBACK)));
    assert_eq!(still.velocity, Vec3::ZERO);
}
/// `LivingEntity.hurtServer`: a helmet takes a quarter of a `#damages_helmet` hit.
#[test]
fn a_helmet_softens_named_damage_that_damages_helmets() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    for (tags, helmet, health) in [
        (NamedDamage::DAMAGES_HELMET, true, 7.0),
        (NamedDamage::DAMAGES_HELMET, false, 6.0),
        (0, true, 6.0),
    ] {
        let mut mob = pig();
        let helmet = helmet.then(|| "minecraft:iron_helmet".into());
        mob.extra
            .set_slot_id(horizon_items::equipment::HEAD, helmet);
        assert!(mob.damage(level, 4.0, fire(tags)));
        assert_eq!(mob.health, health, "{tags}");
    }
}
#[test]
fn named_tags_control_resistance_and_specialist_enchantments() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut mob = pig();
    mob.add_effect("minecraft:resistance", -1, 0);
    assert!(mob.damage(level, 2.0, fire(0)));
    assert!((mob.health - 8.4).abs() < 0.00001);
    let mut bypass = pig();
    bypass.add_effect("minecraft:resistance", -1, 0);
    assert!(bypass.damage(level, 2.0, fire(NamedDamage::BYPASSES_RESISTANCE)));
    assert_eq!(bypass.health, 8.0);
    let mut no_effects = pig();
    no_effects.add_effect("minecraft:resistance", -1, 0);
    gear::set(
        &mut no_effects,
        gear::CHEST,
        vec![("minecraft:fire_protection".into(), 4)],
    );
    assert!(no_effects.damage(level, 2.0, fire(NamedDamage::BYPASSES_EFFECTS)));
    assert_eq!(no_effects.health, 8.0);
    // #bypasses_enchantments (#11308): a warden's sonic boom, or a named
    // type with the tag, is not reduced by Protection, as
    // getDamageAfterMagicAbsorb returns it before the enchantments.
    for kind in [
        DamageKind::SonicBoom,
        DamageKind::Named(NamedDamage::new(
            "example:boom",
            NamedDamage::BYPASSES_ARMOR | NamedDamage::BYPASSES_ENCHANTMENTS,
        )),
    ] {
        let mut plated = pig();
        gear::set(
            &mut plated,
            gear::CHEST,
            vec![("minecraft:protection".into(), 4)],
        );
        assert!(plated.damage(level, 4.0, Damage::of(kind)));
        assert_eq!(plated.health, 6.0, "{kind:?}");
    }
    let mut armor = gear::Gear::default();
    armor.slots[gear::FEET] = vec![("minecraft:feather_falling".into(), 4)];
    armor.slots[gear::CHEST] = vec![("minecraft:blast_protection".into(), 4)];
    let kind = |tags| DamageKind::Named(NamedDamage::new("example:impact", tags));
    assert_eq!(gear::protection_points(&armor, kind(0)), 0.0);
    assert_eq!(
        gear::protection_points(&armor, kind(NamedDamage::IS_FALL)),
        12.0
    );
    assert_eq!(
        gear::protection_points(&armor, kind(NamedDamage::IS_EXPLOSION)),
        8.0
    );
}
