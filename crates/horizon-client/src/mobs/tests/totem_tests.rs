use super::*;

fn fox() -> Mob {
    let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
    t.species = Species::Fox;
    t.max_health = 10.0;
    Mob::new(1, Arc::new(t), Vec3::ZERO, 0.0)
}

#[test]
fn instant_damage_from_death_protection_does_not_reflect_the_killing_blast_again() {
    let mut level = crate::health::TestLevel::new(0);
    let mut ghast = fox();
    let kind = Arc::make_mut(&mut ghast.kind);
    kind.species = Species::Ghast;
    kind.id = "minecraft:ghast".into();
    ghast.extra.set_main_hand(Some("minecraft:stick".into()));
    ghast.extra.hand_protection = Some(HandProtection {
        main: Some(vec![crate::items::ConsumeEffect::ApplyEffects {
            probability: 1.0,
            effects: vec![crate::items::ConsumeEffectSpec {
                id: "minecraft:instant_damage".into(),
                duration: 1,
                amplifier: 8,
                ambient: false,
                show_particles: true,
                show_icon: true,
            }],
        }]),
        off: None,
    });
    let attack = crate::health::Attack {
        attacker: 7,
        living_cause: Some(Who::Player),
        direct: Some(12),
        projectile: Some(12),
        projectile_is_large_fireball: true,
        ..Default::default()
    };
    let blast = Damage {
        attacker: Some(Who::Player),
        ..Damage::of(DamageKind::Explosion)
    };
    assert!(ghast.damage(&mut level.level().attacked_by(&attack), 1.0, blast));
    assert!(ghast.extra.main_hand_id().is_none());
    assert_eq!(
        ghast.health, 0.0,
        "1536 magic exceeds the 1000 blast cooldown"
    );
    assert_eq!(ghast.last_damage.unwrap().0.kind, DamageKind::Magic);
}

#[test]
fn death_component_instant_healing_obeys_inversion_cap_and_dead_state() {
    let mut level = crate::health::TestLevel::new(0);
    for (undead, id) in [
        (false, "minecraft:instant_health"),
        (true, "minecraft:instant_damage"),
    ] {
        let mut mob = fox();
        let mut kind = (*mob.kind).clone();
        kind.flags.undead = undead;
        mob.kind = Arc::new(kind);
        mob.health = 1.0;
        let effect = crate::items::ConsumeEffect::ApplyEffects {
            probability: 1.0,
            effects: vec![crate::items::ConsumeEffectSpec {
                id: id.into(),
                duration: 1,
                amplifier: 1,
                ambient: false,
                show_particles: true,
                show_icon: true,
            }],
        };
        mob.apply_consume_effect(&mut level.level(), &effect);
        assert_eq!(mob.health, 9.0);
        mob.apply_consume_effect(&mut level.level(), &effect);
        assert_eq!(mob.health, 10.0);
        mob.health = 0.0;
        mob.apply_consume_effect(&mut level.level(), &effect);
        assert_eq!(
            mob.health, 0.0,
            "instant healing does not revive a dead mob"
        );
    }
}

/// `LivingEntity.checkTotemDeathProtection`: a totem in the mouth takes
/// the killing blow, the fox stays at 1 health with the totem's effects,
/// and entity event 35 tells the clients to draw it.
#[test]
fn a_totem_in_the_mouth_saves_a_fox() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = fox();
    m.extra
        .set_main_hand(Some("minecraft:totem_of_undying".into()));
    assert!(m.damage(level, 1000.0, Damage::of(DamageKind::Generic)));
    assert!(m.alive(), "the totem kept it alive");
    assert_eq!(m.health, 1.0);
    assert_eq!(m.extra.main_hand_id(), None, "the totem was used up");
    // DeathProtection.TOTEM_EFFECTS.
    assert_eq!(
        m.extra.effects,
        vec![
            crate::mobs::StoredEffect::new("minecraft:regeneration", 900, 1),
            crate::mobs::StoredEffect::new("minecraft:absorption", 100, 1),
            crate::mobs::StoredEffect::new("minecraft:fire_resistance", 800, 0),
        ]
    );
    assert!(
        m.outbox
            .iter()
            .any(|e| matches!(e, MobEvent::EntityEvent { event: 35, .. }))
    );
}

/// `getItemInHand` asks the main hand first, then the off hand.
#[test]
fn a_totem_in_the_off_hand_saves_a_fox_too() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = fox();
    m.extra.set_slot_id(
        horizon_items::equipment::OFFHAND,
        Some("minecraft:totem_of_undying".into()),
    );
    assert!(m.damage(level, 1000.0, Damage::of(DamageKind::Generic)));
    assert!(m.alive());
    assert_eq!(m.health, 1.0);
    assert_eq!(m.extra.off_hand_id(), None);
}

/// Without one in either hand the blow kills it as before.
#[test]
fn without_a_totem_the_blow_kills() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = fox();
    m.extra
        .set_main_hand(Some("minecraft:sweet_berries".into()));
    assert!(m.damage(level, 1000.0, Damage::of(DamageKind::Generic)));
    assert!(!m.alive());
}

/// `DamageTypeTags.BYPASSES_INVULNERABILITY` (`/kill`, the void) is not
/// something a totem answers.
#[test]
fn a_bypassing_killing_blow_ignores_the_totem() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = fox();
    m.extra
        .set_main_hand(Some("minecraft:totem_of_undying".into()));
    assert!(m.damage(level, 1000.0, Damage::of(DamageKind::GenericKill)));
    assert!(!m.alive());
    assert_eq!(
        m.extra.main_hand_id(),
        Some("minecraft:totem_of_undying"),
        "the totem is still in the mouth"
    );
}

#[test]
fn non_hand_death_protection_fallback_saves_mob_when_supplied_and_respects_guards() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn supply(
        _: crate::health::DamageLevel<'_>,
        _: crate::health::Hurting<'_>,
    ) -> Option<crate::items::ItemStack> {
        CALLS.fetch_add(1, Ordering::Relaxed);
        Some(crate::items::ItemStack::new(
            "minecraft:totem_of_undying",
            1,
        ))
    }
    fn decline(
        _: crate::health::DamageLevel<'_>,
        _: crate::health::Hurting<'_>,
    ) -> Option<crate::items::ItemStack> {
        None
    }
    fn cancel_hand(
        _: crate::health::DamageLevel<'_>,
        _: crate::health::Hurting<'_>,
        _: bool,
    ) -> bool {
        true
    }

    // Empty hands + supplied stack -> mob survives at 1 health with totem effects.
    CALLS.store(0, Ordering::Relaxed);
    let mut test_level = crate::health::TestLevel::with_hooks(
        0,
        crate::health::DamageHooks {
            death_protection: Some(supply),
            ..crate::health::DamageHooks::NONE
        },
    );
    let mut m = fox();
    assert!(m.damage(
        &mut test_level.level(),
        1000.0,
        Damage::of(DamageKind::Generic)
    ));
    assert!(m.alive());
    assert_eq!(m.health, 1.0);
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    assert_eq!(
        m.extra.effects,
        vec![
            crate::mobs::StoredEffect::new("minecraft:regeneration", 900, 1),
            crate::mobs::StoredEffect::new("minecraft:absorption", 100, 1),
            crate::mobs::StoredEffect::new("minecraft:fire_resistance", 800, 0),
        ]
    );
    assert!(
        m.outbox
            .iter()
            .any(|e| matches!(e, MobEvent::EntityEvent { event: 35, .. }))
    );

    // Empty hands + None answer -> mob dies.
    let mut decline_level = crate::health::TestLevel::with_hooks(
        0,
        crate::health::DamageHooks {
            death_protection: Some(decline),
            ..crate::health::DamageHooks::NONE
        },
    );
    let mut m2 = fox();
    assert!(m2.damage(
        &mut decline_level.level(),
        1000.0,
        Damage::of(DamageKind::Generic)
    ));
    assert!(!m2.alive());

    // Bypasses invulnerability -> fallback is never called and mob dies.
    CALLS.store(0, Ordering::Relaxed);
    let mut m3 = fox();
    assert!(m3.damage(
        &mut test_level.level(),
        1000.0,
        Damage::of(DamageKind::GenericKill)
    ));
    assert!(!m3.alive());
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);

    // Hand totem canceled by living_use_totem -> fallback is NOT called.
    CALLS.store(0, Ordering::Relaxed);
    let mut cancel_level = crate::health::TestLevel::with_hooks(
        0,
        crate::health::DamageHooks {
            totem: Some(cancel_hand),
            death_protection: Some(supply),
            ..crate::health::DamageHooks::NONE
        },
    );
    let mut m4 = fox();
    m4.extra
        .set_main_hand(Some("minecraft:totem_of_undying".into()));
    assert!(m4.damage(
        &mut cancel_level.level(),
        1000.0,
        Damage::of(DamageKind::Generic)
    ));
    assert!(!m4.alive());
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
}
