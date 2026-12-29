use super::*;
use crate::items::ItemInfo;
use std::collections::HashMap;

fn test_items() -> Items {
    let mut items = Items::empty();
    for (id, max_stack, max_damage, default_damage) in [
        ("minecraft:stone", 64, 0, None),
        ("minecraft:diamond_sword", 1, 1561, Some(0)),
        ("minecraft:shulker_box", 1, 0, None),
        ("minecraft:apple", 64, 0, None),
    ] {
        let mut components = vec!["minecraft:max_stack_size".to_owned()];
        if default_damage.is_some() {
            components.push("minecraft:damage".to_owned());
            components.push("minecraft:max_damage".to_owned());
        }
        Arc::make_mut(&mut items.items).insert(
            Arc::from(id),
            ItemInfo {
                id: Arc::from(id),
                max_stack,
                damage: default_damage.unwrap_or(0),
                max_damage,
                components,
                ..ItemInfo::default()
            },
        );
    }
    let mut sword_proto = Compound::default();
    sword_proto.insert(JavaString::from("minecraft:max_stack_size"), Tag::Int(1));
    sword_proto.insert(JavaString::from("minecraft:damage"), Tag::Int(0));
    sword_proto.insert(JavaString::from("minecraft:max_damage"), Tag::Int(1561));
    items.component_defaults = Arc::new(HashMap::from([(
        "minecraft:diamond_sword".to_owned(),
        sword_proto,
    )]));
    items
}

#[test]
fn invalid_component_values_report_their_paths() {
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.damage = u32::MAX;
    assert_eq!(
        item_to_json(Some(&sword)).unwrap_err().field(),
        Some("components.minecraft:damage")
    );
    for (component, value, key) in [
        ("use_effects", r#"{"can_sprint":42}"#, "can_sprint"),
        (
            "use_effects",
            r#"{"interact_vibrations":0}"#,
            "interact_vibrations",
        ),
        ("custom_data", r#"{"keep":7,"missing":null}"#, "missing"),
    ] {
        let input = format!(r#"{{"id":"stone","components":{{"minecraft:{component}":{value}}}}}"#);
        let field = format!("components.minecraft:{component}.{key}");
        assert_eq!(
            item_from_json(&input).unwrap_err().field(),
            Some(field.as_str())
        );
    }
}

#[test]
fn unrepresentable_patch_values_fail_at_the_component() {
    for (component, key, value, path) in [
        (
            "minecraft:use_effects",
            "speed_multiplier",
            Tag::Float(f32::NAN.to_bits()),
            "components.minecraft:use_effects",
        ),
        (
            "minecraft:use_remainder",
            "count",
            Tag::Int(100),
            "components.minecraft:use_remainder.count",
        ),
    ] {
        let tag = Tag::Compound(Compound::from([(JavaString::from(key), value)]));
        let patch = Compound::from([(JavaString::from(component), tag)]);
        let err = encode_component_patch(&patch, None).unwrap_err();
        assert_eq!(err.field(), Some(path));
    }
}

#[test]
fn encoded_json_respects_the_input_size_bound() {
    let data = "a".repeat(MAX_JSON_BYTES - 59);
    let input = format!(r#"{{"id":"stone","components":{{"custom_data":{{"a":"{data}"}}}}}}"#);
    let stack = item_from_json(&input).unwrap();
    assert!(matches!(
        item_to_json(stack.as_ref()),
        Err(ItemJsonCodecError::InvalidJson { .. })
    ));
}

#[test]
fn firework_flags_are_json_booleans() {
    let explosion = serde_json::json!({
        "shape": "star", "colors": [1], "has_trail": true, "has_twinkle": true
    });
    let input = serde_json::json!({"id":"stone","components":{
        "minecraft:firework_explosion": explosion,
        "minecraft:fireworks": {"flight_duration":1,"explosions":[explosion]}
    }});
    let stack = item_from_json(&input.to_string()).unwrap();
    let encoded: Value = serde_json::from_str(&item_to_json(stack.as_ref()).unwrap()).unwrap();
    let patch = &encoded["components"];
    for flag in ["has_trail", "has_twinkle"] {
        assert_eq!(patch["minecraft:firework_explosion"][flag], true);
        assert_eq!(patch["minecraft:fireworks"]["explosions"][0][flag], true);
    }
}

#[test]
fn empty_stack_roundtrips_as_empty_json_object() {
    assert_eq!(item_to_json(None).unwrap(), "{}");
    assert_eq!(item_from_json("{}").unwrap(), None);
    let air = ItemStack::new("minecraft:air", 1);
    assert_eq!(item_to_json(Some(&air)).unwrap(), "{}");
}

#[test]
fn plain_stack_encodes_with_id_and_count_and_decodes_null_optionals() {
    let stone = ItemStack::new("minecraft:stone", 16);
    let json = item_to_json(Some(&stone)).unwrap();
    let parsed: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!({"id": "minecraft:stone", "count": 16})
    );
    assert_eq!(item_from_json(&json).unwrap(), Some(stone));

    // Optional count/components accept absence and JSON null, bare id gets minecraft:
    let defaulted = item_from_json(r#"{"id":"stone","count":null,"components":null}"#).unwrap();
    assert_eq!(defaulted, Some(ItemStack::new("minecraft:stone", 1)));
}

#[test]
fn multi_component_stack_preserves_json_types_and_removals() {
    let items = test_items();
    let input = serde_json::json!({
        "id": "minecraft:diamond_sword",
        "count": 1,
        "components": {
            "minecraft:damage": 5,
            "minecraft:enchantments": {
                "minecraft:sharpness": 3
            },
            "minecraft:custom_name": {
                "text": "Blade",
                "italic": false,
                "bold": true
            },
            "minecraft:minimum_attack_charge": 0.5,
            "minecraft:enchantment_glint_override": true,
            "minecraft:unbreakable": {},
            "!minecraft:max_damage": {}
        }
    });
    let stack = item_from_json_with(&input.to_string(), Some(&items), |_| true)
        .unwrap()
        .unwrap();
    assert_eq!(&*stack.item, "minecraft:diamond_sword");
    assert_eq!(stack.count, 1);
    assert_eq!(stack.damage, 5);

    let encoded = item_to_json_with(Some(&stack), Some(&items)).unwrap();
    let encoded_val: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(encoded_val, input);
}

#[test]
fn prototype_defaults_are_elided_on_encode_and_decode() {
    let items = test_items();
    let input = r#"{"id":"minecraft:diamond_sword","count":1,"components":{"minecraft:damage":0,"minecraft:max_stack_size":1}}"#;
    let stack = item_from_json_with(input, Some(&items), |_| true)
        .unwrap()
        .unwrap();
    let encoded = item_to_json_with(Some(&stack), Some(&items)).unwrap();
    let encoded_val: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(
        encoded_val,
        serde_json::json!({"id": "minecraft:diamond_sword", "count": 1})
    );
}

#[test]
fn nested_templates_omit_default_count_of_one() {
    let items = test_items();
    let input = serde_json::json!({
        "id": "minecraft:shulker_box",
        "count": 1,
        "components": {
            "minecraft:container": [
                {
                    "slot": 0,
                    "item": {
                        "id": "minecraft:apple"
                    }
                },
                {
                    "slot": 1,
                    "item": {
                        "id": "minecraft:stone",
                        "count": 32
                    }
                }
            ]
        }
    });
    let stack = item_from_json_with(&input.to_string(), Some(&items), |_| true)
        .unwrap()
        .unwrap();
    let encoded = item_to_json_with(Some(&stack), Some(&items)).unwrap();
    let encoded_val: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(encoded_val, input);
}

#[test]
fn strict_json_ops_errors_name_the_failing_field() {
    let items = test_items();
    let decode = |s: &str| item_from_json_with(s, Some(&items), |_| true).unwrap_err();

    assert!(matches!(
        decode("{"),
        ItemJsonCodecError::InvalidJson { .. }
    ));
    assert!(matches!(
        decode("[]"),
        ItemJsonCodecError::InvalidValue { .. }
    ));

    assert_eq!(decode(r#"{"count":1}"#).field(), Some("id"));
    assert_eq!(decode(r#"{"id":"minecraft:air"}"#).field(), Some("id"));
    assert_eq!(decode(r#"{"id":"nomod:missing"}"#).field(), Some("id"));
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","count":0}"#).field(),
        Some("count")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","count":100}"#).field(),
        Some("count")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","count":true}"#).field(),
        Some("count")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","count":1.5}"#).field(),
        Some("count")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":[]}"#).field(),
        Some("components")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":{"minecraft:damage":true}}"#).field(),
        Some("components.minecraft:damage")
    );
    assert_eq!(
        decode(
            r#"{"id":"minecraft:stone","components":{"minecraft:enchantment_glint_override":1}}"#
        )
        .field(),
        Some("components.minecraft:enchantment_glint_override")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":{"minecraft:unbreakable":true}}"#).field(),
        Some("components.minecraft:unbreakable")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":{"!minecraft:damage":true}}"#).field(),
        Some("components.!minecraft:damage")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":{"minecraft:enchantments":{"minecraft:sharpness":0}}}"#).field(),
        Some("components.minecraft:enchantments.minecraft:sharpness")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":{"minecraft:use_remainder":{"id":"minecraft:air"}}}"#).field(),
        Some("components.minecraft:use_remainder.id")
    );
    assert_eq!(
        decode(r#"{"id":"minecraft:stone","components":{"minecraft:map_post_processing":0}}"#)
            .field(),
        Some("components.minecraft:map_post_processing")
    );
}

#[test]
fn custom_model_flags_encode_as_booleans_even_from_legacy_numbers() {
    for flags in [serde_json::json!([true, false]), serde_json::json!([1, 0])] {
        let input = serde_json::json!({"id":"stick","components":{
            "minecraft:custom_model_data": {"flags": flags, "colors": [1, 0]}
        }});
        let stack = item_from_json(&input.to_string()).unwrap();
        let encoded: Value = serde_json::from_str(&item_to_json(stack.as_ref()).unwrap()).unwrap();
        let model = &encoded["components"]["minecraft:custom_model_data"];
        assert_eq!(model["flags"], serde_json::json!([true, false]));
        assert_eq!(model["colors"], serde_json::json!([1, 0]));
    }
}
