use super::*;

/// `MobEffectInstance.tickServer` on a stand: a finite effect counts
/// down and promotes its hidden weaker instance when it spends;
/// an infinite one never counts down.
#[test]
fn a_stands_effects_count_down_and_promote_their_hidden_instance() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    assert!(stand.add_effect_with("minecraft:speed", 2, 1, false, true));
    assert!(stand.add_effect_with("minecraft:speed", 200, 0, true, false));
    assert!(stand.add_effect_with("minecraft:unluck", -1, 0, false, true));
    assert_eq!(stand.effect_chains.len(), 1);
    stand.tick_effects(20.0);
    assert_eq!(
        stand
            .effects
            .iter()
            .find(|e| e.id == "minecraft:speed")
            .map(|e| e.duration),
        Some(1)
    );
    stand.tick_effects(20.0);
    // The spent strong instance is replaced by its hidden weaker one,
    // which itself counted down with it (200 -> 198).
    let speed = stand
        .effects
        .iter()
        .find(|e| e.id == "minecraft:speed")
        .expect("promoted hidden speed");
    assert_eq!((speed.amplifier, speed.duration), (0, 198));
    assert_eq!(stand.effect_chains.len(), 0);
    assert!(stand.ambient_effects.contains(&"minecraft:speed"));
    assert!(stand.hidden_effects.contains(&"minecraft:speed"));
    assert_eq!(
        stand
            .effects
            .iter()
            .find(|e| e.id == "minecraft:unluck")
            .map(|e| e.duration),
        Some(-1),
        "an infinite effect never counts down"
    );
}

/// `RegenerationMobEffect` on a stand: heals 1 when the entering
/// duration is a multiple of `50 >> amplifier`, clamped to the max
/// health; an infinite regeneration heals on the stand's tick count.
#[test]
fn regeneration_heals_a_stand_on_its_interval_and_clamps() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.health = 10.0;
    stand.add_effect_with("minecraft:regeneration", 51, 0, false, true);
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 10.0, "51 is no multiple of 50");
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 11.0, "healed at duration 50");
    stand.health = 19.5;
    stand.effects[0].duration = 100;
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 20.0, "the heal stops at the max health");
    // Amplifier 1 halves the interval to 25 ticks.
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.health = 10.0;
    stand.add_effect_with("minecraft:regeneration", 25, 1, false, true);
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 11.0);

    // An infinite effect times by the stand's tick count (`age`), which
    // the game tick advances whether or not an effect is active: at
    // tick count 49 there is no heal, at 50 there is.
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.health = 10.0;
    stand.age = 49;
    stand.add_effect_with("minecraft:regeneration", -1, 0, false, true);
    assert!(!stand.effects_will_tick());
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 10.0, "no heal at tick count 49");
    stand.age = 50;
    assert!(stand.effects_will_tick());
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 11.0, "healed at tick count 50");
}

/// `HealOrHarmMobEffect` on a stand: instant health heals `4 << amplifier`
/// on every tick the effect has time left; instant damage's magic hurt is
/// refused by `ArmorStand.hurtServer`, as poison's and wither's are.
#[test]
fn instant_health_heals_a_stand_but_the_harmful_periodics_do_not_hurt_it() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.health = 10.0;
    stand.add_effect_with("minecraft:instant_health", 3, 0, false, true);
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 14.0);
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 18.0);
    stand.tick_effects(20.0);
    assert_eq!(stand.health, 20.0, "clamped at the max health");
    assert!(stand.effects.is_empty(), "spent after its 3 ticks");

    for (effect, duration) in [
        ("minecraft:poison", 25),
        ("minecraft:wither", 40),
        ("minecraft:instant_damage", 5),
    ] {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.health = 10.0;
        stand.add_effect_with(effect, duration, 0, false, true);
        stand.tick_effects(20.0);
        assert_eq!(
            stand.health, 10.0,
            "{effect} at its hurting tick leaves the stand's health alone"
        );
    }
}

/// `AbsorptionMobEffect` on a stand: with no absorption amount left its
/// tickServer drops the effect before it counts down; with some left it
/// counts down like any other effect.
#[test]
fn an_absorption_effect_without_absorption_left_drops() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.add_effect_with("minecraft:absorption", 10, 0, false, true);
    stand.tick_effects(20.0);
    assert!(stand.effects.is_empty(), "dropped on its first tick");

    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.absorption_amount = 4.0;
    stand.add_effect_with("minecraft:absorption", 10, 0, false, true);
    stand.tick_effects(20.0);
    assert_eq!(
        stand
            .effects
            .iter()
            .find(|e| e.id == "minecraft:absorption")
            .map(|e| e.duration),
        Some(9)
    );
}

/// `hasRemainingDuration` on a stand: a loaded non-positive finite
/// duration (here `i32::MIN`) ticks nothing — no decrement (which would
/// wrap to MAX), no hidden-chain countdown — and the retain drops the
/// effect with its chain, as vanilla's tickServer returning false does.
#[test]
fn a_spent_duration_ticks_out_instead_of_wrapping() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    stand.effects.push(crate::mobs::StoredEffect::new(
        "minecraft:speed",
        i32::MIN,
        0,
    ));
    stand
        .effect_chains
        .push(crate::effects::EffectInstance::new(
            "minecraft:speed",
            100,
            0,
        ));
    stand.tick_effects(20.0);
    assert!(
        stand.effects.is_empty() && stand.effect_chains.is_empty(),
        "the spent effect and its hidden chain drop together"
    );
}

/// The stand tick's counters gate: an infinite effect with no hidden
/// chain ticking behind it changes nothing, so the stand stays
/// untouched; a finite hidden chain behind an infinite effect, a
/// finite effect and a spent effect (which `tick_effects` drops) all
/// still wake it.
#[test]
fn effects_will_tick_only_when_tick_effects_would_change_something() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    assert!(stand.add_effect_with("minecraft:glowing", -1, 0, false, true));
    assert!(!stand.effects_will_tick());
    stand
        .effect_chains
        .push(crate::effects::EffectInstance::new(
            "minecraft:glowing",
            100,
            0,
        ));
    assert!(stand.effects_will_tick());
    stand.effect_chains[0].duration = 0;
    assert!(!stand.effects_will_tick());

    let mut finite = ArmorStand::new(2, Vec3::ZERO, 0.0);
    assert!(finite.add_effect_with("minecraft:speed", 100, 0, false, true));
    assert!(finite.effects_will_tick());

    let mut spent = ArmorStand::new(3, Vec3::ZERO, 0.0);
    assert!(spent.add_effect_with("minecraft:speed", 0, 0, false, true));
    assert!(spent.effects_will_tick());

    let mut absorption = ArmorStand::new(4, Vec3::ZERO, 0.0);
    assert!(absorption.add_effect_with("minecraft:absorption", -1, 0, false, true));
    assert!(
        absorption.effects_will_tick(),
        "depleted absorption must drop"
    );
    absorption.absorption_amount = 4.0;
    assert!(!absorption.effects_will_tick());
}
