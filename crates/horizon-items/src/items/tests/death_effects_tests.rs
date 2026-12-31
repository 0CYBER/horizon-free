use super::*;
#[test]
fn the_totems_component_reads_clear_then_three_effects() {
    let totem = serde_json::json!({"death_effects": [
        {"type": "minecraft:clear_all_effects"},
        {"type": "minecraft:apply_effects", "effects": [
            {"amplifier": 1, "duration": 900, "id": "minecraft:regeneration", "show_icon": true},
            {"amplifier": 1, "duration": 100, "id": "minecraft:absorption", "show_icon": true},
            {"duration": 800, "id": "minecraft:fire_resistance", "show_icon": true}
        ]}
    ]});
    let effects = parse_death_effects(&totem).unwrap();
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0], ConsumeEffect::ClearAllEffects);
    let ConsumeEffect::ApplyEffects {
        effects,
        probability,
    } = &effects[1]
    else {
        panic!("second effect is apply_effects");
    };
    assert_eq!(*probability, 1.0);
    let ids: Vec<_> = effects
        .iter()
        .map(|e| (e.id.as_str(), e.duration, e.amplifier))
        .collect();
    assert_eq!(
        ids,
        [
            ("minecraft:regeneration", 900, 1),
            ("minecraft:absorption", 100, 1),
            ("minecraft:fire_resistance", 800, 0)
        ]
    );
}
#[test]
fn an_empty_component_has_no_effects() {
    assert!(
        parse_death_effects(&serde_json::json!({}))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn effect_flags_read_as_bytes_too() {
    let spec = consume_effect_spec(&serde_json::json!({
        "id": "minecraft:nausea",
        "duration": 40,
        "show_particles": 0,
        "show_icon": 0
    }))
    .unwrap();
    assert!(!spec.show_particles && !spec.show_icon);
    let spec =
        consume_effect_spec(&serde_json::json!({"id": "minecraft:nausea", "show_particles": 1}))
            .unwrap();
    assert!(spec.show_particles && spec.show_icon);
    assert_eq!(json_flag(&serde_json::json!(true)), Some(true));
    assert_eq!(json_flag(&serde_json::json!("x")), None);
}
