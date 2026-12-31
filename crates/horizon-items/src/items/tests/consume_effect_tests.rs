use super::*;

#[test]
fn teleport_effect_keeps_numeric_particle_flags() {
    let mut effect = serde_json::json!({"type": "minecraft:teleport_randomly"});
    let particles = |effect: &Value| {
        let Some(ConsumeEffect::TeleportRandomly(teleport)) = parse_consume_effect(effect) else {
            panic!("expected a teleport consume effect");
        };
        teleport.directional_particles
    };

    assert!(particles(&effect));
    effect["directional_particles"] = serde_json::json!(0);
    assert!(!particles(&effect));
    effect["directional_particles"] = serde_json::json!(1);
    assert!(particles(&effect));
    effect["directional_particles"] = serde_json::json!(false);
    assert!(!particles(&effect));
}

#[test]
fn effects_keep_their_ambient_and_particle_flags() {
    let quiet =
        serde_json::json!({"id": "minecraft:haste", "duration": 3600, "show_particles": false});
    let s = consume_effect_spec(&quiet).unwrap();
    assert_eq!(
        (s.id.as_str(), s.duration, s.amplifier),
        ("minecraft:haste", 3600, 0)
    );
    assert!(!s.ambient && !s.show_particles);
    let plain = consume_effect_spec(&serde_json::json!({"id": "minecraft:regeneration"})).unwrap();
    assert!(!plain.ambient && plain.show_particles);
}

#[test]
fn invalid_native_consume_payload_refuses_component() {
    let bad = serde_json::json!({"on_consume_effects": [{"type": "mymod:charge", "data": null}]});
    assert!(parse_consumable(&bad).is_err());
    let good = serde_json::json!({"on_consume_effects": [{"type": "mymod:charge", "amount": 42}]});
    let value = parse_consumable(&good).unwrap();
    let copy = value.clone();
    let (ConsumeEffect::Native { data: a, .. }, ConsumeEffect::Native { data: b, .. }) =
        (&value.effects[0], &copy.effects[0])
    else {
        panic!("native payload")
    };
    assert!(Arc::ptr_eq(a, b));
}

#[test]
fn a_mods_own_consume_effect_kind_is_kept() {
    let v = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
    // A mod's own kind: Native with its JSON.
    let native = parse_consume_effect(&v(r#"{"type":"mymod:energy_boost","amount":42}"#)).unwrap();
    assert!(matches!(&native, ConsumeEffect::Native { kind, data }
        if kind == "mymod:energy_boost" && data.get("amount") == Some(&horizon_core::nbt::Tag::Byte(42))));
    // A bare vanilla name and its namespaced form are the same kind.
    let bare = parse_consume_effect(&v(
        r#"{"type":"apply_effects","effects":[{"id":"minecraft:speed","duration":100}]}"#,
    ))
    .unwrap();
    assert!(matches!(bare, ConsumeEffect::ApplyEffects { .. }));
    let named = parse_consume_effect(&v(
        r#"{"type":"minecraft:apply_effects","effects":[{"id":"minecraft:speed","duration":100}]}"#,
    ))
    .unwrap();
    assert!(matches!(named, ConsumeEffect::ApplyEffects { .. }));
    // An empty namespace is minecraft's too (`Identifier.bySeparator`).
    let empty = parse_consume_effect(&v(r#"{"type":":clear_all_effects"}"#)).unwrap();
    assert!(matches!(empty, ConsumeEffect::ClearAllEffects));
    // An unknown minecraft: kind and a missing type are dropped.
    assert!(parse_consume_effect(&v(r#"{"type":"minecraft:future"}"#)).is_none());
    assert!(parse_consume_effect(&v(r#"{"amount":42}"#)).is_none());
}
