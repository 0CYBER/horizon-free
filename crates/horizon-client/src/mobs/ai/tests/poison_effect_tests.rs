use super::*;
use crate::mobs::MobTypes;
use std::sync::Arc;

#[test]
fn poison_effect_damages_living_mobs_but_not_undead() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };

    // Pig is not undead: should take damage from poison.
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, pig_kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.add_effect("poison", 100, 0);
    assert_eq!(pig.extra.effects[0].id, "minecraft:poison");
    let initial_pig_health = pig.health;
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(
        pig.health,
        initial_pig_health - 1.0,
        "living mob should take 1.0 damage from poison"
    );

    // LivingEntity.canBeAffected: addEffect refuses poison on an undead mob.
    let zombie_kind = Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
    let mut zombie = Mob::new(2, zombie_kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    zombie.add_effect("poison", 100, 0);
    assert!(zombie.extra.effects.is_empty(), "addEffect refuses poison");
    let initial_zombie_health = zombie.health;
    tick_effects(
        &mut zombie,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(
        zombie.health, initial_zombie_health,
        "a refused poison never hurts the zombie"
    );
}

/// `LivingEntity.readAdditionalSaveData` keeps every saved effect, without
/// `canBeAffected`, and `PoisonMobEffect` / `RegenerationMobEffect` tick on
/// any mob: a zombie loaded with Poison is hurt and one loaded with
/// Regeneration is healed, though `addEffect` refuses both (#20836).
#[test]
#[ignore = "daily"]
fn saved_poison_and_regeneration_tick_on_undead_mobs() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let data = MobTypes::load(&root).unwrap();
    let zombie_kind = Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
    let ctx = crate::test_resources::server_loop_context();
    let mut test_level = crate::health::TestLevel::new(0);

    let mut poisoned = Mob::new(1, zombie_kind.clone(), Vec3::new(0.0, 4.0, 0.0), 0.0);
    poisoned.load_effect(crate::mobs::StoredEffect::new("minecraft:poison", 100, 0));
    let health = poisoned.health;
    tick_effects(&mut poisoned, ctx, &mut test_level.level(), None, |_| {});
    assert_eq!(poisoned.health, health - 1.0, "saved poison hurts a zombie");

    let mut healing = Mob::new(2, zombie_kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    healing.health = 5.0;
    healing.load_effect(crate::mobs::StoredEffect::new(
        "minecraft:regeneration",
        100,
        0,
    ));
    tick_effects(&mut healing, ctx, &mut test_level.level(), None, |_| {});
    assert_eq!(healing.health, 6.0, "saved regeneration heals a zombie");
}

/// `LivingEntity.addEffect` runs `AbsorptionMobEffect.onEffectStarted` for
/// every effect it accepts: the same Absorption given again refills the
/// shield, and a weaker one still tops it up to its own level (#11386).
#[test]
fn absorption_refills_on_every_accepted_add() {
    let Some(data) = test_mob_types() else {
        return;
    };
    let kind = Arc::new(data.types.get("minecraft:cow").unwrap().clone());
    let mut cow = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    cow.add_effect("absorption", 600, 0);
    assert_eq!(cow.absorption, 4.0);
    // A hit used it up.
    cow.absorption = 0.0;
    cow.add_effect("absorption", 600, 0);
    assert_eq!(cow.absorption, 4.0, "the same effect again refills it");
    cow.add_effect("absorption", 600, 2);
    assert_eq!(cow.absorption, 12.0);
    cow.absorption = 2.0;
    cow.add_effect("absorption", 600, 0);
    assert_eq!(cow.absorption, 4.0, "a weaker one tops it up to its level");
}

/// Instant health and harm given at amplifier 32 shift by 0, as Java's
/// `<<` does (#11386).
#[test]
fn instant_effects_shift_like_java_on_mobs() {
    let Some(data) = test_mob_types() else {
        return;
    };
    let kind = Arc::new(data.types.get("minecraft:iron_golem").unwrap().clone());
    let mut golem = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    golem.attrs.max_health = 100.0;
    golem.health = 60.0;
    golem.add_effect("instant_health", 6, 32);
    tick_effects(
        &mut golem,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        None,
        |_| {},
    );
    assert_eq!(golem.health, 64.0);
}

/// A mob's effects act on it: instant health and harm (inverted for the
/// undead), Resistance taking 20% a level off a hit, Absorption soaking
/// damage before health, Slow Falling capping gravity while it falls.
#[test]
fn mob_effects_heal_harm_resist_absorb_and_slow_the_fall() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };
    let make = |name: &str| {
        let kind = Arc::new(data.types.get(name).unwrap().clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
        m.attrs.max_health = 100.0;
        m.health = 60.0;
        m
    };
    // instant_health 1 heals 8 a tick, instant_damage 0 hurts 6 once (hit frames).
    let mut golem = make("minecraft:iron_golem");
    golem.add_effect("instant_health", 6, 1);
    tick_effects(
        &mut golem,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(golem.health, 68.0);
    let mut golem = make("minecraft:iron_golem");
    golem.add_effect("instant_damage", 6, 0);
    tick_effects(
        &mut golem,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(golem.health, 54.0);
    // The undead are healed by harm.
    let mut zombie = make("minecraft:zombie");
    zombie.add_effect("instant_damage", 6, 0);
    tick_effects(
        &mut zombie,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(zombie.health, 64.0);
    // Resistance V (amplifier 4) takes it all, III takes 80%.
    let mut golem = make("minecraft:iron_golem");
    golem.health = 100.0;
    golem.add_effect("resistance", 100, 4);
    golem.damage(level, 5.0, Damage::of(DamageKind::Generic));
    assert_eq!(golem.health, 100.0);
    let mut golem = make("minecraft:iron_golem");
    golem.health = 100.0;
    golem.add_effect("resistance", 100, 2);
    golem.damage(level, 10.0, Damage::of(DamageKind::Generic));
    assert_eq!(golem.health, 96.0);
    // Absorption II: 8 hearts-halves, 5 damage leaves 3 and costs no health.
    let mut golem = make("minecraft:iron_golem");
    golem.health = 100.0;
    golem.add_effect("absorption", 100, 1);
    assert_eq!(golem.absorption, 8.0);
    golem.damage(level, 5.0, Damage::of(DamageKind::Generic));
    assert_eq!((golem.health, golem.absorption), (100.0, 3.0));
    // Slow Falling: gravity floors at 0.01 while falling, not while rising.
    let mut pig = make("minecraft:pig");
    let full = pig.effective_gravity();
    pig.add_effect("slow_falling", 100, 0);
    assert!(full > 0.01);
    assert_eq!(pig.effective_gravity(), 0.01);
    pig.velocity.y = 0.5;
    assert_eq!(pig.effective_gravity(), full);
}

#[test]
fn invisibility_flag_updates_only_when_effects_change() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };
    let kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.add_effect("invisibility", 4, 0);
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert!(
        !pig.is_invisible(),
        "the flag flips at sync, not in the tick"
    );
    update_data_before_sync(&mut pig);
    assert!(pig.is_invisible());
    pig.invisible = false;
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    update_data_before_sync(&mut pig);
    assert!(!pig.is_invisible());
    pig.add_effect("speed", 10, 0);
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    update_data_before_sync(&mut pig);
    assert!(pig.is_invisible());
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    update_data_before_sync(&mut pig);
    assert!(!pig.is_invisible());
}

#[test]
fn effect_refresh_every_600_ticks_resets_manual_visibility() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };
    let kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.add_effect("speed", 602, 0);
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert!(!pig.is_invisible());
    pig.invisible = true;
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    update_data_before_sync(&mut pig);
    assert_eq!(pig.extra.effects[0].duration, 600);
    assert!(
        !pig.is_invisible(),
        "LivingEntity's periodic effect update clears the manual flag at duration 600"
    );
}

/// `LivingEntity.tickEffects` ticks each effect with the mob's list in
/// place: a Poison hit reads Resistance there (0.8 of 1.0 at level I).
#[test]
fn effect_ticks_find_the_other_effects() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, pig_kind.clone(), Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.health = 20.0;
    pig.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:poison", 25, 0));
    pig.extra.effects.push(crate::mobs::StoredEffect::new(
        "minecraft:resistance",
        -1,
        0,
    ));
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(pig.health, 19.2);
    // `onMobHurt` finds Infested in the same in-place list: the hurt mob
    // leaves a silverfish call in the outbox.
    let spawned = (0..100).any(|seed| {
        let mut pig = Mob::new(2, pig_kind.clone(), Vec3::new(0.0, 4.0, 0.0), 0.0);
        pig.random =
            horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(seed));
        pig.extra
            .effects
            .push(crate::mobs::StoredEffect::new("minecraft:poison", 25, 0));
        pig.extra
            .effects
            .push(crate::mobs::StoredEffect::new("minecraft:infested", -1, 0));
        tick_effects(
            &mut pig,
            crate::test_resources::server_loop_context(),
            level,
            None,
            |_| {},
        );
        pig.outbox
            .iter()
            .any(|e| matches!(e, MobEvent::Infested { .. }))
    });
    assert!(spawned, "a hurt while infested pushes Infested");
}

/// `MobEffectInstance.hasRemainingDuration` is false at 0 ticks, so an effect
/// loaded with `duration: 0` is over on its first tick instead of counting
/// down to -1, the value that means infinite.
#[test]
fn a_zero_duration_effect_is_dropped_not_made_infinite() {
    let Some(data) = test_mob_types() else {
        return;
    };
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, pig_kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.health = 20.0;
    pig.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:poison", 0, 0));
    let mut test_level = crate::health::TestLevel::new(0);
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        &mut test_level.level(),
        None,
        |_| {},
    );
    assert!(pig.extra.effects.is_empty());
    // A poison with no remaining duration does not get its first tick either.
    assert_eq!(pig.health, 20.0);
}

/// `checkTotemDeathProtection` inside a tick's damage adds the totem's
/// effects to the live list: they stay on the mob after the tick.
#[test]
fn a_totem_fired_by_effect_damage_keeps_its_effects() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, pig_kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.extra
        .set_main_hand(Some("minecraft:totem_of_undying".into()));
    pig.extra.effects.push(crate::mobs::StoredEffect::new(
        "minecraft:instant_damage",
        5,
        4,
    ));
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(pig.health, 1.0);
    for effect in [
        "minecraft:regeneration",
        "minecraft:absorption",
        "minecraft:fire_resistance",
    ] {
        assert!(
            pig.extra
                .effects
                .iter()
                .any(|e| e.id == effect && e.duration > 0),
            "{effect} kept after the totem fired"
        );
    }
}

/// `WitherMobEffect.applyEffectTick` hurts with `wither`, not `magic`:
/// the damage the tick deals keeps its kind.
#[test]
fn the_wither_effect_hurts_with_wither() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let Some(data) = test_mob_types() else {
        return;
    };
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(1, pig_kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    pig.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:wither", 40, 0));
    tick_effects(
        &mut pig,
        crate::test_resources::server_loop_context(),
        level,
        None,
        |_| {},
    );
    assert_eq!(
        pig.last_damage.map(|(d, _)| d.kind),
        Some(DamageKind::Wither)
    );
}
