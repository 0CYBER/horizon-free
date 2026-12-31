use super::*;

#[test]
fn saved_nested_numbers_use_their_component_codec_types() {
    let stack = parse_stack(r#"
        {id:"minecraft:stick",count:1,components:{
            "minecraft:food":{nutrition:3,saturation:0.25d},
            "minecraft:use_cooldown":{seconds:2,cooldown_group:"example:group"},
            "minecraft:tool":{default_mining_speed:2,rules:[{blocks:"minecraft:stone",speed:4d}]},
            "minecraft:attribute_modifiers":[{type:"minecraft:attack_damage",id:"example:bonus",amount:3,operation:"add_value",slot:"any"}],
            "minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",duration:20,amplifier:200}]}
        }}
    "#).unwrap().unwrap();
    let saved = encode_components(&stack).unwrap();
    let get = |id| saved.get(id).unwrap();
    assert_eq!(
        get("minecraft:food").get("saturation"),
        Some(&Tag::Float(0.25_f32.to_bits()))
    );
    assert_eq!(get("minecraft:food").get("nutrition"), Some(&Tag::Int(3)));
    assert_eq!(
        get("minecraft:use_cooldown").get("seconds"),
        Some(&Tag::Float(2.0_f32.to_bits()))
    );
    let tool = get("minecraft:tool");
    assert_eq!(
        tool.get("default_mining_speed"),
        Some(&Tag::Float(2.0_f32.to_bits()))
    );
    let Some(Tag::List(rules)) = tool.get("rules") else {
        panic!("tool rules")
    };
    assert_eq!(rules[0].get("speed"), Some(&Tag::Float(4.0_f32.to_bits())));
    let Tag::List(modifiers) = get("minecraft:attribute_modifiers") else {
        panic!("attribute modifiers")
    };
    assert_eq!(
        modifiers[0].get("amount"),
        Some(&Tag::Double(3.0_f64.to_bits()))
    );
    assert_eq!(modifiers[0].get("slot"), None);
    let Some(Tag::List(effects)) = get("minecraft:potion_contents").get("custom_effects") else {
        panic!("custom effects")
    };
    assert_eq!(effects[0].get("amplifier"), Some(&Tag::Byte(-56)));
    let nbt = crate::item_nbt::item_to_nbt(&stack);
    let reloaded = crate::item_nbt::item_from_nbt(&nbt).unwrap();
    assert_eq!(
        reloaded.custom_potion_effects(),
        [("minecraft:speed".into(), 20, 200)]
    );
}

#[test]
fn nested_food_with_equivalent_numeric_tag_is_not_saved_over_prototype() {
    let Tag::Compound(prototype) = Tag::compound([(
        "minecraft:food",
        Tag::compound([
            ("nutrition", Tag::Int(3)),
            ("saturation", Tag::Float(0.25_f32.to_bits())),
        ]),
    )]) else {
        unreachable!()
    };
    let prototypes = std::collections::HashMap::from([("minecraft:apple".to_owned(), prototype)]);
    let stack = parse_stack_in(
        r#"{id:"minecraft:apple",count:1,components:{"minecraft:food":{nutrition:3,saturation:0.25d}}}"#,
        &prototypes,
    ).unwrap().unwrap();
    assert_eq!(encode_components(&stack), None);
}

#[test]
fn saved_scalar_float_components_use_float_tags() {
    let stack = parse_stack(r#"{id:"minecraft:nether_gold_ore",count:1,components:{"minecraft:potion_duration_scale":0.25d,"minecraft:minimum_attack_charge":1,"example:raw":2d}}"#)
        .unwrap()
        .unwrap();
    let saved = encode_components(&stack).unwrap();
    assert_eq!(
        saved.get("minecraft:potion_duration_scale"),
        Some(&Tag::Float(0.25_f32.to_bits()))
    );
    assert_eq!(
        saved.get("minecraft:minimum_attack_charge"),
        Some(&Tag::Float(1.0_f32.to_bits()))
    );
    assert_eq!(
        saved.get("example:raw"),
        Some(&Tag::Double(2.0_f64.to_bits()))
    );
}

#[test]
fn potion_duration_scale_equal_to_prototype_is_not_saved() {
    let id = "minecraft:honey_bottle";
    let component = "minecraft:potion_duration_scale";
    let Tag::Compound(prototype) = Tag::compound([(component, Tag::Float(1.0_f32.to_bits()))])
    else {
        unreachable!();
    };
    let prototypes = std::collections::HashMap::from([(id.to_owned(), prototype)]);
    let equal = parse_stack_in(
        r#"{id:"minecraft:honey_bottle",count:1,components:{"minecraft:potion_duration_scale":1d}}"#,
        &prototypes,
    )
    .unwrap()
    .unwrap();
    assert_eq!(encode_components(&equal), None);

    let distinct = parse_stack_in(
        r#"{id:"minecraft:honey_bottle",count:1,components:{"minecraft:potion_duration_scale":0.5d}}"#,
        &prototypes,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        encode_components(&distinct).unwrap().get(component),
        Some(&Tag::Float(0.5_f32.to_bits()))
    );
}

#[test]
fn invalid_payload_replacements_leave_existing_component_unchanged() {
    for (id, field) in [
        ("minecraft:consumable", "on_consume_effects"),
        ("minecraft:death_protection", "death_effects"),
    ] {
        let good = Tag::compound([(
            field,
            Tag::List(vec![Tag::compound([
                ("type", Tag::String("example:charge".into())),
                ("amount", Tag::Int(42)),
            ])]),
        )]);
        let bad = Tag::compound([(
            field,
            Tag::List(vec![Tag::compound([
                ("type", Tag::String("example:charge".into())),
                ("amount", Tag::End),
            ])]),
        )]);
        let mut data = StackData::default();
        data.set_other(id, Some(good.clone()));
        let consumable = data.consumable.clone();
        let death = data.death_protection.clone();
        data.set_other(id, Some(bad));
        assert_eq!(data.other(id), Some(&good));
        if let Some(before) = consumable {
            assert!(Arc::ptr_eq(&before, data.consumable.as_ref().unwrap()));
        }
        if let Some(before) = death {
            assert!(Arc::ptr_eq(
                &before,
                data.death_protection.as_ref().unwrap()
            ));
        }
        data.set_other(id, None);
        assert!(data.other(id).is_none());
    }
}

#[test]
fn death_payload_is_decoded_once_and_replaced_with_component() {
    use crate::items::ConsumeEffect;
    let component = Tag::compound([(
        "death_effects",
        Tag::List(vec![Tag::compound([
            ("type", Tag::String("example:charge".into())),
            ("amount", Tag::Int(42)),
        ])]),
    )]);
    let patch = Tag::compound([("minecraft:death_protection", component.clone())]);
    let (_, extra) = decode_components(Some(&patch));
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.extra = extra;
    let copied = stack.clone();
    let (ConsumeEffect::Native { data: a, .. }, ConsumeEffect::Native { data: b, .. }) = (
        &stack.death_protection(None).unwrap()[0],
        &copied.death_protection(None).unwrap()[0],
    ) else {
        panic!("native effect")
    };
    assert!(Arc::ptr_eq(a, b));
    assert_eq!(a.get("amount"), Some(&Tag::Byte(42)));
    assert_eq!(components_tag(0, stack.data()), Some(patch));
    stack
        .data_mut()
        .set_other("minecraft:death_protection", Some(component));
    assert!(matches!(
        &stack.death_protection(None).unwrap()[0],
        ConsumeEffect::Native { .. }
    ));
    stack
        .data_mut()
        .set_other("minecraft:death_protection", None);
    assert!(stack.death_protection(None).is_none());
}

#[test]
fn damage_keeps_a_canonical_int_including_explicit_zero() {
    for damage in [0, 5] {
        let original = Tag::compound([("minecraft:damage", Tag::Int(damage))]);
        let (decoded, extra) = decode_components(Some(&original));
        assert_eq!(decoded, damage as u32);
        let encoded = components_tag(decoded, extra.as_deref());
        assert_eq!(encoded, Some(original));
    }
    let removed = Tag::compound([("!minecraft:damage", Tag::Compound(Default::default()))]);
    let (damage, extra) = decode_components(Some(&removed));
    assert_eq!(components_tag(damage, extra.as_deref()), Some(removed));
}

#[test]
fn extra_snapshot_codec_omits_typed_damage_but_preserves_the_patch() {
    for damage in [0, 5] {
        let original = Tag::compound([("minecraft:damage", Tag::Int(damage))]);
        let (damage, extra) = decode_components(Some(&original));
        let stack = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:iron_sword", 1)
        };
        assert_eq!(encode_extra_components(&stack), None);
        assert_eq!(encode_components(&stack), Some(original));
    }
    let patch = Tag::compound([
        ("minecraft:damage", Tag::Int(5)),
        (
            "minecraft:custom_name",
            Tag::String(JavaString::from("Snapshot")),
        ),
        ("!minecraft:consumable", Tag::Compound(Default::default())),
    ]);
    let (damage, extra) = decode_components(Some(&patch));
    let stack = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:iron_sword", 1)
    };
    let mut expected = patch;
    if let Tag::Compound(entries) = &mut expected {
        entries.remove(&JavaString::from("minecraft:damage"));
    }
    assert_eq!(encode_extra_components(&stack), Some(expected));
}

#[test]
fn explicit_empty_and_preserved_values_are_carried() {
    let original = Tag::compound([(
        "minecraft:potion_contents",
        Tag::Compound(Default::default()),
    )]);
    let (_, extra) = decode_components(Some(&original));
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.extra = extra;
    assert!(stack.carries_component(None, "minecraft:potion_contents"));
    assert_eq!(components_tag(0, stack.data()), Some(original));
    stack
        .data_mut()
        .set_other("minecraft:potion_contents", None);
    assert!(!stack.carries_component(None, "minecraft:potion_contents"));
    stack
        .data_mut()
        .set_other("minecraft:repair_cost", Some(Tag::Int(5)));
    assert!(stack.carries_component(None, "minecraft:repair_cost"));
    assert_eq!(
        components_tag(0, stack.data())
            .unwrap()
            .get("minecraft:repair_cost"),
        Some(&Tag::Int(5))
    );
    stack
        .data_mut()
        .set_loot_component("minecraft:repair_cost", &Some(Tag::Int(5)));
    assert!(stack.carries_component(None, "minecraft:repair_cost"));
}

#[test]
#[ignore = "daily"]
fn default_component_presence_and_removal() {
    let items = crate::items::prepared_items().expect("prepared item resources");
    let info = items.get("minecraft:stick").expect("stick");
    let component = info.components.first().expect("default component");
    let mut stack = ItemStack::new("minecraft:stick", 1);
    assert!(stack.carries_component(Some(info), component));
    stack.data_mut().set_other(
        &format!("!{component}"),
        Some(Tag::Compound(Default::default())),
    );
    assert!(!stack.carries_component(Some(info), component));
}

/// `map_post_processing` is transient: a stack carries it while `components_tag` saves
/// nothing for it, so a presence check reads the live field.
#[test]
fn a_transient_component_is_carried_but_not_saved() {
    let mut map = ItemStack::new("minecraft:filled_map", 1);
    map.data_mut().map_post_processing = Some(1);
    assert!(map.carries_component(None, "minecraft:map_post_processing"));
    assert!(!map.carries_component(None, "minecraft:enchantments"));
    assert!(components_tag(map.damage, map.data()).is_none());
}

/// A removed default is not carried; a stack's own value is.
#[test]
fn a_removed_component_is_not_carried() {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack
        .data_mut()
        .set_other("!minecraft:lore", Some(Tag::String("removed".into())));
    assert!(!stack.carries_component(None, "minecraft:lore"));
    stack
        .data_mut()
        .set_other("minecraft:custom_data", Some(Tag::String("kept".into())));
    assert!(stack.carries_component(None, "minecraft:custom_data"));
}
