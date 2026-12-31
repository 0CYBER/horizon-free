use super::sensor_scan_tests::kind;
use super::*;

fn witch() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:witch".into();
    k.species = Species::Witch;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// `MobEffectInstance.update` for the flags of an effect a mob has: a new instance that is
/// not ambient takes the ambient flag off an ambient one, one that is ambient does not unless
/// the effect itself changes, and visibility is always the new instance's.
#[test]
fn an_effect_added_again_updates_its_ambient_and_visible_flags_as_vanilla() {
    let mut m = witch();
    let speed = "minecraft:speed";
    // A new effect takes its flags as they are.
    assert!(m.add_effect_with("speed", 600, 0, true, false));
    assert!(m.extra.ambient_effects.contains(&speed) && m.extra.hidden_effects.contains(&speed));
    // The same effect, no stronger and no longer, ambient again and visible: ambient stays
    // (nothing changed), the visibility follows.
    assert!(m.add_effect_with("speed", 100, 0, true, true));
    assert_eq!(
        m.extra.effects,
        vec![crate::mobs::StoredEffect::new(speed, 600, 0)]
    );
    assert!(m.extra.ambient_effects.contains(&speed) && !m.extra.hidden_effects.contains(&speed));
    // Not ambient: it takes the flag off, though nothing else changed.
    assert!(m.add_effect_with("speed", 100, 0, false, true));
    assert!(!m.extra.ambient_effects.contains(&speed));
    // Ambient over a not ambient one that does not change: not taken; one that changes: taken.
    assert!(!m.add_effect_with("speed", 100, 0, true, true));
    assert!(!m.extra.ambient_effects.contains(&speed));
    assert!(m.add_effect_with("speed", 900, 0, true, true));
    assert!(m.extra.ambient_effects.contains(&speed));
    assert_eq!(
        m.extra.effects,
        vec![crate::mobs::StoredEffect::new(speed, 900, 0)]
    );
}

/// `LivingEntity.addEffect` of a potion's whole instance (a splash's or a tipped arrow's):
/// the mob keeps its ambient, particle and icon flags, and refuses it as `add_effect` does.
#[test]
fn a_mob_takes_a_potions_instance_with_its_flags() {
    let mut m = witch();
    let mut speed = crate::effects::EffectInstance::new("speed", 200, 0).with_flags(true, false);
    speed.show_icon = false;
    assert!(m.add_effect_from("speed", speed));
    let name = "minecraft:speed";
    assert!(m.extra.ambient_effects.contains(&name));
    assert!(m.extra.hidden_effects.contains(&name));
    assert!(!m.extra.effects[0].show_icon);
    let mut undead = witch();
    Arc::make_mut(&mut undead.kind).flags.undead = true;
    let poison = crate::effects::EffectInstance::new("poison", 200, 0);
    assert!(!undead.add_effect_from("poison", poison));
    assert!(undead.extra.effects.is_empty());
}

/// `MobEffectInstance.showIcon` on a mob: a new instance keeps its own, `update` always takes
/// the incoming one (a change by itself counts), and the basic overload leaves it alone.
#[test]
fn a_mobs_effect_keeps_its_icon_flag_apart_from_its_particles() {
    let mut m = witch();
    let speed = "minecraft:speed";
    let instance = |ticks, show_icon| {
        let mut e = crate::effects::EffectInstance::new(speed, ticks, 0);
        e.show_icon = show_icon;
        e
    };
    let icon = |m: &Mob| m.extra.effects[0].show_icon;
    assert!(m.add_effect_instance(speed, instance(600, false)));
    assert!(!icon(&m) && !m.extra.hidden_effects.contains(&speed));
    assert!(m.add_effect_instance(speed, instance(100, true)));
    assert!(icon(&m));
    assert!(m.add_effect_instance(speed, instance(100, false)));
    m.add_effect("speed", 900, 0);
    assert!(!icon(&m));
    assert_eq!(m.extra.effects[0].duration, 900);
}

#[test]
fn absorption_refills_on_equal_and_weaker_adds() {
    let mut m = witch();
    m.add_effect_with("absorption", 200, 1, false, true);
    m.absorption = 0.0;
    assert!(!m.add_effect_with("absorption", 100, 1, false, true));
    assert_eq!(m.absorption, 8.0);
    m.absorption = 0.0;
    m.add_effect("minecraft:absorption", 50, 0);
    assert_eq!(m.absorption, 4.0);
    assert_eq!(m.extra.effects[0].amplifier, 1);
    assert_eq!(m.extra.effects[0].duration, 200);
}

#[test]
fn absorption_downgrade_keeps_spent_hearts() {
    // LivingEntity.onEffectUpdated -> refreshDirtyAttributes clamps
    // absorption to the new MAX_ABSORPTION (4 for amplifier 0); it never raises it.
    let mut m = witch();
    m.add_effect_with("absorption", 200, 0, false, true);
    m.add_effect_with("absorption", 90, 1, false, true);
    assert_eq!(m.absorption, 8.0);
    m.absorption = 2.0;
    for _ in 0..90 {
        ai::tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
            |_| {},
        );
    }
    assert_eq!(
        m.extra.effects,
        vec![crate::mobs::StoredEffect::new(
            "minecraft:absorption",
            110,
            0
        )]
    );
    assert_eq!(m.absorption, 2.0);
}

#[test]
fn heal_without_a_mod_adds_the_amount_up_to_the_maximum() {
    let context = crate::test_resources::server_loop_context();
    let mut m = witch();
    m.health = m.attrs.max_health - 3.0;
    m.heal(context, 2.0);
    assert_eq!(m.health, m.attrs.max_health - 1.0);
    m.heal(context, 5.0);
    assert_eq!(m.health, m.attrs.max_health);
}

#[test]
fn an_effect_counted_down_leaves_when_no_mod_holds_it() {
    let mut m = witch();
    m.add_effect_with("speed", 3, 0, false, true);
    for _ in 0..4 {
        ai::tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
            |_| {},
        );
    }
    assert!(m.extra.effects.is_empty(), "{:?}", m.extra.effects);
}

#[test]
fn stronger_effect_restores_its_hidden_predecessor_after_expiry() {
    let mut m = witch();
    m.add_effect_with("speed", 200, 0, false, true);
    m.add_effect_with("speed", 90, 1, false, true);
    for _ in 0..90 {
        ai::tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
            |_| {},
        );
    }
    assert_eq!(
        m.extra.effects,
        vec![crate::mobs::StoredEffect::new("minecraft:speed", 110, 0)]
    );
}

#[test]
fn resolved_instances_preserve_mob_identity_through_hidden_promotion() {
    let mut m = witch();
    let def = horizon_client_core::potions::effect("speed").unwrap();
    let effect = "minecraft:speed";
    assert!(m.add_effect_instance(effect, crate::effects::EffectInstance::from_def(def, 2, 1)));
    assert!(!m.add_effect_instance(effect, crate::effects::EffectInstance::from_def(def, 5, 0)));
    assert_eq!(m.extra.effect_chains[0].id, effect);
    for _ in 0..2 {
        ai::tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
            |_| {},
        );
    }
    let restored = &m.extra.effects[0];
    assert_eq!(restored.id, "minecraft:speed");
    assert_eq!((restored.duration, restored.amplifier), (3, 0));
    assert_eq!(restored.registry_index, Some(0));
    assert!(m.extra.effect_chains.is_empty());
}

#[test]
fn weaker_longer_effect_returns_with_its_flags_and_removal_clears_the_chain() {
    let mut m = witch();
    assert!(m.add_effect_with("speed", 2, 1, false, false));
    assert!(!m.add_effect_with("speed", 5, 0, true, false));
    for _ in 0..2 {
        ai::tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
            |_| {},
        );
    }
    assert_eq!(
        m.extra.effects,
        vec![crate::mobs::StoredEffect {
            show_icon: false,
            ..crate::mobs::StoredEffect::new("minecraft:speed", 3, 0)
        }]
    );
    assert!(m.extra.ambient_effects.contains(&"minecraft:speed"));
    assert!(m.extra.hidden_effects.contains(&"minecraft:speed"));
    m.add_effect("speed", 1, 2);
    assert!(m.retain_effects(|_| false));
    assert!(m.extra.effect_chains.is_empty());
    assert!(m.extra.ambient_effects.is_empty());
    assert!(m.extra.hidden_effects.is_empty());
}

/// `LivingEntity.playSecondaryHurtSound`: a `thorns` hit that lands whole
/// sounds `enchant.thorns.hit` where the mob stands, after its own hurt
/// sound and for a silent mob too (`level.playSound`, not the mob's). The
/// rest of a stronger hit inside the hurt cooldown makes no sound, and
/// another kind of hit makes none.
#[test]
fn a_thorns_hit_sounds_where_the_mob_stands() {
    let mut fixture = crate::health::TestLevel::new(0);
    let level = &mut fixture.level();
    let thorns = Damage {
        kind: DamageKind::Thorns,
        attacker: Some(Who::Player),
        from: Some([4.0, 2.0, 3.0]),
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    };
    // playSecondaryHurtSound: HOSTILE for every non-player.
    let sounds = |m: &Mob| -> Vec<(&'static str, [f64; 3], f32, f32)> {
        m.outbox
            .iter()
            .filter_map(|e| match e {
                MobEvent::SourcedSound(s, mod_api::SoundSource::Hostile, at, volume, pitch) => {
                    Some((*s, *at, *volume, *pitch))
                }
                _ => None,
            })
            .collect()
    };
    let mut m = witch();
    m.position = Vec3::new(1.0, 2.0, 3.0);
    m.silent = true;
    assert!(m.damage(level, 4.0, thorns));
    assert_eq!(
        sounds(&m),
        vec![("enchant.thorns.hit", [1.0, 2.0, 3.0], 1.0, 1.0)]
    );
    m.outbox.clear();
    m.damage(level, 8.0, thorns);
    assert!(sounds(&m).is_empty(), "inside the hurt cooldown");

    let mut loud = witch();
    assert!(loud.damage(level, 4.0, thorns));
    let heard = sounds(&loud);
    assert_eq!(heard.last().map(|s| s.0), Some("enchant.thorns.hit"));
    let mut hit = witch();
    assert!(hit.damage(level, 4.0, Damage::player([4.0, 2.0, 3.0])));
    assert_eq!(heard.len(), sounds(&hit).len() + 1, "{heard:?}");
    assert!(sounds(&hit).iter().all(|s| s.0 != "enchant.thorns.hit"));
}

/// `Witch.getDamageAfterMagicAbsorb`: `#witch_resistant_to` (`magic`,
/// `indirect_magic`, `sonic_boom`, `thorns`) takes 15% of the hit, which
/// leaves a 10 health witch on 7 of a 20 hit it would not survive whole.
#[test]
fn a_witch_takes_15_percent_of_a_witch_resistant_hit() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    for resistant in [
        DamageKind::Magic,
        DamageKind::IndirectMagic,
        DamageKind::SonicBoom,
        DamageKind::Thorns,
    ] {
        let mut m = witch();
        assert!(m.damage(level, 20.0, Damage::of(resistant)));
        assert_eq!(m.health, 7.0, "{resistant:?} is in #witch_resistant_to");
    }
}

/// A hit outside the tag (`mob_attack`) takes all of it.
#[test]
fn a_witch_takes_all_of_a_physical_hit() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = witch();
    m.damage(level, 4.0, Damage::of(DamageKind::MobAttack));
    assert_eq!(m.health, 6.0);
}

/// `Witch.getDamageAfterMagicAbsorb`: a source whose entity is the witch
/// itself takes nothing, so its own harming potion cannot hurt it.
#[test]
fn a_witch_takes_nothing_from_its_own_hit() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = witch();
    let own = Damage {
        kind: DamageKind::IndirectMagic,
        attacker: Some(Who::Mob(m.id)),
        from: None,
        attacker_species: Some(Species::Witch),
        direct: false,
        direct_on_fire: false,
    };
    m.damage(level, 20.0, own);
    assert_eq!(m.health, 10.0);
}

/// `damage_by` with a thrown potion's `indirectMagic(potion, owner)`: the
/// hit keeps the potion as its direct entity and is the thrower's (a
/// player's sets `lastHurtByPlayer`, a dispenser's names nobody); the next
/// hit that names no direct entity forgets it.
#[test]
fn a_potion_hit_keeps_its_direct_entity_and_owner() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
    let thrown = Damage::indirect_magic(Some(Who::Player), [0.0, 1.0, 0.0]);
    assert!(m.damage_by(level, 1.0, thrown, "minecraft:splash_potion"));
    assert_eq!(
        m.last_direct.as_ref().and_then(|d| d.as_deref()),
        Some("minecraft:splash_potion")
    );
    let (last, _) = m.last_damage.unwrap();
    assert_eq!(last.kind, DamageKind::IndirectMagic);
    assert_eq!(last.attacker, Some(Who::Player));
    assert_eq!(m.ai.last_hurt_by_player, 100);
    m.invulnerable = 0;
    assert!(m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
    assert_eq!(m.last_direct, None);

    let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
    let dispensed = Damage::indirect_magic(None, [0.0, 1.0, 0.0]);
    assert!(m.damage_by(level, 1.0, dispensed, "minecraft:area_effect_cloud"));
    assert_eq!(
        m.last_direct.as_ref().and_then(|d| d.as_deref()),
        Some("minecraft:area_effect_cloud")
    );
    assert_eq!(m.ai.last_hurt_by_player, 0);
}

/// A harming potion's hit on a witch through `damage_by` is cut to 15%
/// once (`getDamageAfterMagicAbsorb`), not again by the potion code.
#[test]
fn a_witch_takes_15_percent_of_a_potion_hit() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = witch();
    let thrown = Damage::indirect_magic(Some(Who::Player), [0.0, 1.0, 0.0]);
    assert!(m.damage_by(level, 20.0, thrown, "minecraft:splash_potion"));
    assert_eq!(m.health, 7.0);
}
