/// `ExtraCodecs.UNSIGNED_BYTE`: a flight duration above 127 is saved as a negative byte.
#[test]
fn a_long_flight_survives_a_save() {
    for saved in ["200", "-56b"] {
        let tag = patch(&format!(
            "{{\"minecraft:fireworks\":{{flight_duration:{saved}}}}}"
        ));
        let (_, data) = decode_components(Some(&Tag::Compound(tag)));
        assert_eq!(data.unwrap().fireworks, Some((200, Vec::new())), "{saved}");
    }
}

#[test]
fn set_components_applies_prototype_rules_before_accepting_the_patch() {
    let stairs = "minecraft:mud_brick_stairs";
    let bush = "minecraft:bush";
    let compass = "minecraft:compass";
    let mut items = Items::empty();
    items.component_defaults = Arc::new(std::collections::HashMap::from([
        (
            stairs.to_owned(),
            patch(r#"{"minecraft:break_sound":"minecraft:entity.item.break"}"#),
        ),
        (bush.to_owned(), patch(r#"{"minecraft:use_effects":{}}"#)),
    ]));
    for (item, count, before, change, after) in [
        (
            stairs,
            1,
            r#"{"minecraft:break_sound":"minecraft:block.stone.break","minecraft:custom_data":{kept:1}}"#,
            r#"{"minecraft:break_sound":"entity.item.break"}"#,
            r#"{"minecraft:custom_data":{kept:1}}"#,
        ),
        (
            bush,
            1,
            r#"{"minecraft:custom_data":{temporary:1}}"#,
            r#"{"!minecraft:use_effects":{},"!minecraft:custom_data":{}}"#,
            r#"{"!minecraft:use_effects":{}}"#,
        ),
        (
            bush,
            1,
            r#"{"minecraft:custom_data":{kept:1},"minecraft:use_effects":{can_sprint:true}}"#,
            r#"{"minecraft:use_effects":{can_sprint:false}}"#,
            r#"{"minecraft:custom_data":{kept:1}}"#,
        ),
        (
            compass,
            8,
            "{}",
            r#"{"minecraft:max_stack_size":16b}"#,
            r#"{"minecraft:max_stack_size":16}"#,
        ),
        (
            compass,
            8,
            r#"{"minecraft:max_stack_size":16}"#,
            r#"{"minecraft:max_stack_size":100}"#,
            r#"{"minecraft:max_stack_size":16}"#,
        ),
        (
            compass,
            64,
            r#"{"minecraft:custom_data":{kept:1}}"#,
            r#"{"minecraft:max_stack_size":16,"minecraft:rarity":"rare"}"#,
            r#"{"minecraft:custom_data":{kept:1}}"#,
        ),
    ] {
        let mut stack = ItemStack::new(item, count);
        (stack.damage, stack.extra) = decode_components(Some(&Tag::Compound(patch(before))));
        apply_components_and_validate(&mut stack, &patch(change), &items);
        assert_eq!(stack.count, count, "{item}");
        assert_eq!(
            encode_components(&stack),
            Some(Tag::Compound(patch(after))),
            "{item}"
        );
    }
}

fn patch(snbt: &str) -> horizon_core::nbt::Compound {
    let (Tag::Compound(patch), _) = horizon_core::nbt::parse_snbt(snbt).unwrap() else {
        panic!("expected a component patch");
    };
    patch
}

#[test]
fn a_stacks_own_use_effects_decide_how_it_slows() {
    // An item that slows to a half and lets its player sprint.
    let item = crate::items::ItemInfo {
        use_speed: 0.5,
        can_sprint: true,
        ..Default::default()
    };
    for (components, slows) in [
        ("{}", (0.5, false)),
        (r#"{"minecraft:use_effects":{}}"#, (0.2, true)),
        // More than a save takes: only a server can say so.
        (
            r#"{"minecraft:use_effects":{can_sprint:1b,speed_multiplier:2.0f}}"#,
            (2.0, false),
        ),
        (r#"{"!minecraft:use_effects":{}}"#, (0.2, true)),
    ] {
        let mut stack = ItemStack::new("minecraft:stick", 1);
        for (id, value) in patch(components) {
            stack
                .data_mut()
                .set_other(&id.to_string_lossy(), Some(value));
        }
        assert_eq!(stack.use_slowdown(Some(&item)), slows, "{components}");
    }
}

#[test]
fn set_components_keeps_or_replaces_live_map_post_processing() {
    let items = Items::empty();
    let mut map = ItemStack::new("minecraft:filled_map", 1);
    map.data_mut().map_post_processing = Some(1);
    for (change, expected) in [
        (r#"{custom_data:{kept:1}}"#, Some(1)),
        (r#"{map_post_processing:"lock"}"#, Some(0)),
        (r#"{"!map_post_processing":{}}"#, None),
    ] {
        apply_components_and_validate(&mut map, &patch(change), &items);
        assert_eq!(map.data().and_then(|d| d.map_post_processing), expected);
    }
}

#[test]
fn set_components_rejects_invalid_durability_or_contained_counts() {
    let items = Items::empty();
    let mut stack = ItemStack::new("minecraft:compass", 1);
    let nested = r#"{id:"minecraft:compass",count:2,components:{"minecraft:max_stack_size":1}}"#;
    for invalid in [
        r#""minecraft:max_damage":1"#.to_owned(),
        format!(r#""minecraft:container":[{{slot:0,item:{nested}}}]"#),
        format!(r#""minecraft:charged_projectiles":[{nested}]"#),
        format!(r#""minecraft:bundle_contents":[{nested}]"#),
    ] {
        let snbt = format!(r#"{{"minecraft:rarity":"rare",{invalid}}}"#);
        apply_components_and_validate(&mut stack, &patch(&snbt), &items);
        assert_eq!(encode_components(&stack), None, "{invalid}");
    }
}

#[test]
fn set_components_rejects_unknown_ids_and_bad_shapes() {
    let items = Items::empty();
    let before = patch(r#"{"minecraft:custom_data":{kept:1}}"#);
    let mut stack = ItemStack::new("minecraft:compass", 1);
    (stack.damage, stack.extra) = decode_components(Some(&Tag::Compound(before.clone())));
    for invalid in [
        r#"{"minecraft:map_color":255}"#,
        r#"{"!minecraft:map_color":{}}"#,
        r#"{"minecraft:pot_decorations":["minecraft:brick"]}"#,
        r#"{"!minecraft:custom_name":5}"#,
        r#"{"minecraft:use_remainder":5}"#,
        r#"{"minecraft:container":[5]}"#,
        r#"{"minecraft:container":[[1]]}"#,
        r#"{"minecraft:container":[{slot:5,item:{id:"stick",count:0}}]}"#,
    ] {
        apply_components_and_validate(&mut stack, &patch(invalid), &items);
        assert_eq!(
            encode_components(&stack),
            Some(Tag::Compound(before.clone())),
            "{invalid}"
        );
    }
}

#[test]
fn set_components_live_path_accepts_native_mod_component_types() {
    super::component_values::register_native_component_types(["nativetest:charge"]);
    let items = Items::empty();
    let mut stack = ItemStack::new("minecraft:bundle", 1);
    apply_components_and_validate(&mut stack, &patch(r#"{"nativetest:charge":1}"#), &items);
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(r#"{"nativetest:charge":1}"#)))
    );
}

#[test]
fn set_components_rejects_oversized_container_and_charged_projectiles() {
    let slots = |n: usize| {
        (0..n)
            .map(|i| format!(r#"{{slot:{},item:{{id:"minecraft:stone"}}}}"#, i % 256))
            .collect::<Vec<_>>()
            .join(",")
    };
    let reg = horizon_client_core::registries::Registries::default();
    let container = |n: usize| patch(&format!(r#"{{"minecraft:container":[{}]}}"#, slots(n)));
    assert!(component_values::validate_modifier_patch(&container(256), &reg).is_ok());
    let error = component_values::validate_modifier_patch(&container(257), &reg).unwrap_err();
    assert!(error.contains("List too big: 257 > 256"), "{error}");
    let projectiles = |n: usize| {
        patch(&format!(
            r#"{{"minecraft:charged_projectiles":[{}]}}"#,
            vec![r#"{id:"minecraft:arrow"}"#; n].join(",")
        ))
    };
    assert!(component_values::validate_modifier_patch(&projectiles(1024), &reg).is_ok());
    let error = component_values::validate_modifier_patch(&projectiles(1025), &reg).unwrap_err();
    assert!(error.contains("List too big: 1025 > 1024"), "{error}");
}

#[test]
fn set_components_accepts_registered_and_empty_array_components() {
    let mut items = Items::empty();
    std::sync::Arc::make_mut(&mut items.component_registry)
        .persistent_components
        .push("sample:charge".into());
    let before = patch(r#"{"minecraft:custom_data":{kept:1}}"#);
    let mut stack = ItemStack::new("minecraft:bundle", 1);
    (stack.damage, stack.extra) = decode_components(Some(&Tag::Compound(before.clone())));
    // A type the runtime registry holds applies on the live path too.
    apply_components_and_validate(&mut stack, &patch(r#"{"sample:charge":1}"#), &items);
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(
            r#"{"minecraft:custom_data":{kept:1},"sample:charge":1}"#
        )))
    );
    // An empty primitive array reads as an empty list, clearing the bundle.
    apply_components_and_validate(
        &mut stack,
        &patch(r#"{"minecraft:bundle_contents":[{id:"compass"}]}"#),
        &items,
    );
    assert_eq!(stack.data().unwrap().bundle_contents.len(), 1);
    let mut clear = horizon_core::nbt::Compound::new();
    clear.insert("minecraft:bundle_contents".into(), Tag::IntArray(vec![]));
    apply_components_and_validate(&mut stack, &clear, &items);
    assert!(stack.data().unwrap().bundle_contents.is_empty());
}

#[test]
fn contained_violations_name_the_first_oversized_child_in_vanilla_order() {
    let items = Items::empty();
    // A compass stack of `count` carrying its own `max_stack_size`.
    let child = |count: u32, max_stack_size: i32| {
        let mut stack = ItemStack::new("minecraft:compass", count);
        stack.data_mut().other.push((
            "minecraft:max_stack_size".to_owned(),
            Tag::Int(max_stack_size),
        ));
        stack
    };
    let oversized =
        |count: u32| format!("Item stack with count of {count} was larger than maximum: 1");
    // Container first, then bundle contents, then charged projectiles.
    let mut all = ItemStack::new("minecraft:chest", 1);
    all.data_mut().container = vec![(0, child(2, 1))];
    all.data_mut().bundle_contents = vec![child(3, 1)];
    all.data_mut().charged = vec![child(4, 1)];
    assert_eq!(
        strict_contained_violation(&all, &items).as_deref(),
        Some(oversized(2).as_str())
    );
    all.data_mut().container.clear();
    assert_eq!(
        strict_contained_violation(&all, &items).as_deref(),
        Some(oversized(3).as_str())
    );
    all.data_mut().bundle_contents.clear();
    assert_eq!(
        strict_contained_violation(&all, &items).as_deref(),
        Some(oversized(4).as_str())
    );
    // Within the child's own maximum, and with no contents at all: fine.
    all.data_mut().charged = vec![child(4, 4)];
    assert_eq!(strict_contained_violation(&all, &items), None);
    all.data_mut().charged.clear();
    assert_eq!(strict_contained_violation(&all, &items), None);
    assert_eq!(
        strict_contained_violation(&ItemStack::new("minecraft:bundle", 1), &items),
        None
    );
    // Container children are named in slot order, not the order the
    // templates were written in.
    let mut unordered = ItemStack::new("minecraft:chest", 1);
    unordered.data_mut().container = vec![(1, child(3, 1)), (0, child(2, 1))];
    assert_eq!(
        strict_contained_violation(&unordered, &items).as_deref(),
        Some(oversized(2).as_str())
    );
}

#[test]
fn abbreviated_component_keys_decode_with_the_default_namespace() {
    // Vanilla's patch-key codec reads an unnamespaced key under
    // `minecraft:`, at the stack's own patch and in a nested template's.
    let stack = parse_stack(
        r#"{id:"minecraft:bundle",count:1,components:{bundle_contents:[
            {id:"minecraft:ender_pearl",count:17,components:{max_stack_size:32}}
        ]}}"#,
    )
    .unwrap()
    .expect("the bundle stack");
    let pearl = &stack.data().unwrap().bundle_contents[0];
    assert_eq!(pearl.count, 17);
    assert_eq!(pearl.own_max_stack_size(), Some(32));
    let items = Items::empty();
    assert_eq!(strict_contained_violation(&stack, &items), None);
}

#[test]
fn set_components_keeps_overstacked_grandchild_templates() {
    let items = Items::empty();
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    let change = patch(
        r#"{bundle_contents:[{id:"chest",components:{container:[{slot:0,item:{
        id:"compass",count:2,components:{max_stack_size:1}
    }}]}}]}"#,
    );
    apply_components_and_validate(&mut bundle, &change, &items);
    let chest = &bundle.data().unwrap().bundle_contents[0];
    let compass = &chest.data().unwrap().container[0].1;
    assert_eq!(&*compass.item, "minecraft:compass");
    assert_eq!(compass.count, 2);
    assert_eq!(compass.own_max_stack_size(), Some(1));
}

#[test]
fn set_components_validates_unqualified_item_templates() {
    let root = std::env::temp_dir().join(format!("h20490-item-templates-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:ender_pearl":{"minecraft:max_stack_size":16}}"#,
    )
    .unwrap();
    let items = Items::catalog(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    for (item, invalid) in [
        (
            "minecraft:chest",
            r#"{"minecraft:container":[{slot:0,item:{id:"ender_pearl",count:17}}]}"#,
        ),
        (
            "minecraft:bundle",
            r#"{"minecraft:bundle_contents":[{id:"ender_pearl",count:17}]}"#,
        ),
        (
            "minecraft:bundle",
            r#"{bundle_contents:[{id:"compass",count:2,components:{max_stack_size:1}}]}"#,
        ),
        (
            "minecraft:bundle",
            r#"{bundle_contents:[{id:"compass",components:{max_stack_size:100}}]}"#,
        ),
        (
            "minecraft:chest",
            r#"{container:[{slot:0,item:{id:"compass",count:2,components:{max_stack_size:1}}}]}"#,
        ),
        (
            "minecraft:crossbow",
            r#"{charged_projectiles:[{id:"arrow",count:2,components:{max_stack_size:1}}]}"#,
        ),
    ] {
        let mut stack = ItemStack::new(item, 1);
        apply_components_and_validate(&mut stack, &patch(invalid), &items);
        assert_eq!(encode_components(&stack), None, "{invalid}");
    }
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    apply_components_and_validate(
        &mut bundle,
        &patch(r#"{"minecraft:bundle_contents":[{id:"ender_pearl",count:3},"ender_pearl"]}"#),
        &items,
    );
    let pearls = &bundle.data().unwrap().bundle_contents;
    assert_eq!(pearls.len(), 2);
    assert!(
        pearls
            .iter()
            .all(|pearl| &*pearl.item == "minecraft:ender_pearl")
    );
    let contents = crate::bundle::Contents::from_items(&items, pearls.clone()).unwrap();
    assert_eq!(contents.weight_fraction(), 0.25);

    apply_components_and_validate(
        &mut bundle,
        &patch(
            r#"{bundle_contents:[{id:"chest",components:{container:[{slot:0,item:{
            id:"compass",components:{max_stack_size:1b,custom_data:{max_stack_size:100}}
        }}]}}]}"#,
        ),
        &items,
    );
    let chest = &bundle.data().unwrap().bundle_contents[0];
    let compass = &chest.data().unwrap().container[0].1;
    assert_eq!(compass.own_max_stack_size(), Some(1));
    assert_eq!(
        encode_components(compass).unwrap(),
        Tag::Compound(patch(
            r#"{"minecraft:max_stack_size":1,"minecraft:custom_data":{max_stack_size:100}}"#
        )),
    );
}

#[test]
fn container_decodes_each_nested_template_once() {
    let mut item = Tag::compound([("id", Tag::String("minecraft:air".into()))]);
    for level in 1..=8 {
        let id = if level == 8 {
            "minecraft:chest"
        } else {
            "minecraft:air"
        };
        let entry = Tag::compound([("slot", Tag::Int(0)), ("item", item)]);
        item = Tag::compound([
            ("id", Tag::String(id.into())),
            (
                "components",
                Tag::compound([("minecraft:container", Tag::List(vec![entry]))]),
            ),
        ]);
    }
    TEMPLATE_DECODES.set(0);
    let stack = crate::item_nbt::item_from_nbt(&item).unwrap();
    assert_eq!(TEMPLATE_DECODES.get(), 8);
    assert!(stack.container().is_empty());
}

#[test]
fn container_keeps_only_unreadable_entries_when_no_slots_survive() {
    use crate::item_nbt::{item_from_nbt, item_to_nbt};
    use horizon_core::nbt::{Limits, parse_snbt, write_network};

    let chest =
        |contents: &str| {
            parse_snbt(&format!(
            r#"{{id:"minecraft:chest",count:1,components:{{"minecraft:container":{contents}}}}}"#
        )).unwrap().0
        };
    let bytes = |tag: &Tag| write_network(tag, Limits::default()).unwrap();
    for (input, slots, saved) in [
        ("[]", vec![], "[]"),
        (r#"[{slot:1,item:"air"}]"#, vec![], "[]"),
        (
            r#"[{slot:2,item:"dirt"},{item:"stick"},{slot:2,item:"air"},
                {slot:3,item:{id:"sand",count:0}},{slot:5}]"#,
            vec![],
            r#"[{item:"stick"},{slot:3,item:{id:"sand",count:0}},{slot:5}]"#,
        ),
        (
            r#"[{slot:5,item:"dirt"},{slot:1,item:"sand"},{slot:5,item:"air"},
                {slot:2,item:"stone"},{slot:1,item:{id:"dirt",count:2}},
                {slot:2,item:{id:"stick",count:100}},{slot:4}]"#,
            vec![(1, "minecraft:dirt", 2), (2, "minecraft:stone", 1)],
            r#"[{slot:1,item:{id:"minecraft:dirt",count:2}},{slot:2,item:{id:"minecraft:stone"}}]"#,
        ),
        (
            r#"[{slot:256,item:"air"},{slot:255,item:"stone"},{slot:-1,item:"stick"}]"#,
            vec![(0, "minecraft:stick", 1), (255, "minecraft:stone", 1)],
            r#"[{slot:0,item:{id:"minecraft:stick"}},{slot:255,item:{id:"minecraft:stone"}}]"#,
        ),
        (r#"{unexpected:1b}"#, vec![], r#"{unexpected:1b}"#),
    ] {
        let stack = item_from_nbt(&chest(input)).unwrap();
        let actual: Vec<_> = stack
            .container()
            .iter()
            .map(|(slot, item)| (*slot, &*item.item, item.count))
            .collect();
        assert_eq!(actual, slots, "{input}");
        let other = if slots.is_empty() {
            vec![(
                "minecraft:container".to_owned(),
                parse_snbt(saved).unwrap().0,
            )]
        } else {
            vec![]
        };
        assert_eq!(stack.data().unwrap().other, other, "{input}");
        assert_eq!(bytes(&item_to_nbt(&stack)), bytes(&chest(saved)), "{input}");
    }
}

#[test]
fn container_slots_keep_the_last_entry_for_a_slot_in_slot_order() {
    // `ItemContainerContents.fromSlots` treats the entries as an indexed
    // list: a repeated slot replaces the earlier item, and `asSlots`
    // writes the non-empty slots in slot order.
    let stack = parse_stack(
        r#"{id:"minecraft:chest",count:1,components:{container:[
            {slot:2,item:{id:"minecraft:dirt",count:2}},
            {slot:0,item:{id:"minecraft:stone",count:1}},
            {slot:0,item:{id:"minecraft:stone",count:3}}
        ]}}"#,
    )
    .unwrap()
    .expect("the chest stack");
    let decoded: Vec<_> = stack
        .data()
        .unwrap()
        .container
        .iter()
        .map(|(slot, item)| (*slot, item.count))
        .collect();
    assert_eq!(decoded, vec![(0, 3), (2, 2)]);
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(
            r#"{"minecraft:container":[
                {slot:0,item:{id:"minecraft:stone",count:3}},
                {slot:2,item:{id:"minecraft:dirt",count:2}}
            ]}"#
        ))),
    );
}

#[test]
fn container_air_entries_are_empty_slots() {
    let stack = parse_stack(
        r#"{id:"minecraft:chest",count:1,components:{container:[
            {slot:0,item:{id:"minecraft:stone",count:1}},
            {slot:0,item:{id:"minecraft:air"}},
            {slot:1,item:{id:"minecraft:air"}},
            {slot:2,item:{id:"minecraft:dirt",count:2}}
        ]}}"#,
    )
    .unwrap()
    .expect("the chest stack");
    assert_eq!(
        stack
            .data()
            .unwrap()
            .container
            .iter()
            .map(|(slot, item)| (*slot, item.count))
            .collect::<Vec<_>>(),
        vec![(2, 2)],
    );
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(
            r#"{"minecraft:container":[{slot:2,item:{id:"minecraft:dirt",count:2}}]}"#
        ))),
    );
}

#[test]
fn container_air_entries_that_empty_the_component_encode_an_empty_list() {
    let stack = parse_stack(
        r#"{id:"minecraft:chest",count:1,components:{container:[
            {slot:0,item:{id:"minecraft:stone",count:1}},
            {slot:0,item:{id:"minecraft:air"}},
            {slot:1,item:{id:"minecraft:air"}},
            {slot:2,item:{id:"minecraft:dirt",count:2}},
            {slot:2,item:{id:"minecraft:air"}}
        ]}}"#,
    )
    .unwrap()
    .expect("the chest stack");
    assert!(stack.data().unwrap().container.is_empty());
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(r#"{"minecraft:container":[]}"#))),
    );
}

/// Only a component's own name makes its JSON raw: a decoration, a key of a map or a field may be
/// called the same.
#[test]
fn a_component_is_raw_by_its_place_not_by_a_name_further_in() {
    use serde_json::json;
    let read = |id: &str, value: serde_json::Value| component_json_to_tag(id, &value);
    let mark = json!({"type": "minecraft:red_x", "x": 1, "z": 2, "rotation": 0});
    for name in ["custom_data", "minecraft:entity_data", "components", "bees"] {
        let tag = read("minecraft:map_decorations", json!({name: mark}));
        let x = tag.get(name).and_then(|mark| mark.get("x"));
        assert_eq!(x, Some(&Tag::Int(1)), "{name}");
    }
    let one = |tag: Option<&Tag>| tag.and_then(|tag| tag.get("a")).cloned();
    let raw = json!({"a": 1});
    // A component by either spelling of its name.
    for id in ["custom_data", "minecraft:block_entity_data"] {
        assert_eq!(
            one(Some(&read(id, raw.clone()))),
            Some(Tag::Byte(1)),
            "{id}"
        );
    }
    // SNBT text of a whole compound is that compound, for every raw component.
    for id in RAW_COMPONENTS {
        let text = |text: &str| read(id, json!(text));
        let want = horizon_core::nbt::parse_snbt("{a:1b,b:0.5f,c:300}")
            .unwrap()
            .0;
        assert_eq!(text("{a:1b,b:0.5f,c:300}"), want, "{id}");
        assert_eq!(text(" {a:1b,b:0.5f,c:300} "), want, "{id}");
        // Vanilla refuses any other text; it stays text here and gives the item no data.
        for bad in ["hello", "[1]", "{a:1} x", "{a:1", ""] {
            assert_eq!(text(bad), Tag::String(bad.into()), "{id}, {bad}");
        }
    }
    // The components of an item inside, however deep, and the parts of a predicate on one.
    let stick = |key: &str| json!({"id": "minecraft:stick", key: {"minecraft:custom_data": raw}});
    for key in ["components", "predicates"] {
        let tag = read(
            "minecraft:container",
            json!([{"slot": 0, "item": stick(key)}]),
        );
        let Tag::List(slots) = &tag else {
            panic!("{tag:?}")
        };
        let data = slots[0].get("item").and_then(|item| item.get(key));
        let data = data.and_then(|data| data.get("minecraft:custom_data"));
        assert_eq!(one(data), Some(Tag::Byte(1)), "{key}");
        assert_eq!(slots[0].get("slot"), Some(&Tag::Int(0)));
    }
    // A bee's own data in a hive, and in an item that holds a hive.
    let hive = json!([{"entity_data": raw, "ticks_in_hive": 7}]);
    let nested = json!([{"id": "minecraft:beehive", "components": {"bees": hive}}]);
    let nested = read("minecraft:bundle_contents", nested);
    let Tag::List(items) = &nested else {
        panic!("{nested:?}")
    };
    let inside = items[0]
        .get("components")
        .and_then(|c| c.get("bees"))
        .unwrap();
    for bees in [&read("minecraft:bees", hive.clone()), inside] {
        let Tag::List(bees) = bees else {
            panic!("{bees:?}")
        };
        assert_eq!(one(bees[0].get("entity_data")), Some(Tag::Byte(1)));
        assert_eq!(bees[0].get("ticks_in_hive"), Some(&Tag::Int(7)));
    }
}

/// `PatchedDataComponentMap.applyPatch`: values equal to the loaded prototype (whose
/// JSON numbers load as their narrowest tag) leave the patch; differing values,
/// removals of its components and components it lacks stay; a removal of one it lacks goes.
#[test]
fn values_equal_to_the_prototype_leave_the_patch() {
    let prototype = |json: serde_json::Value| {
        horizon_core::json_nbt::json_to_compound(json.as_object().unwrap()).unwrap()
    };
    let pickaxe = prototype(serde_json::json!({
        "minecraft:damage": 0, "minecraft:max_damage": 250,
        "minecraft:max_stack_size": 1, "minecraft:repair_cost": 0,
        "minecraft:enchantments": {}
    }));
    let built = |item: &str, snbt: &str, prototype: &horizon_core::nbt::Compound| {
        let patch = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
        let (damage, extra) = decode_components_for_item(item, Some(&patch));
        let mut stack = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count: 1,
            damage,
            extra,
        };
        drop_prototype_values(&mut stack, prototype);
        encode_components(&stack)
    };
    let snbt = |text: &str| Some(horizon_core::nbt::parse_snbt(text).unwrap().0);
    let iron = "minecraft:iron_pickaxe";
    for equal in [
        r#"{"minecraft:damage":0}"#,
        r#"{"minecraft:damage":0,"minecraft:max_damage":250}"#,
        r#"{"minecraft:repair_cost":0,"minecraft:max_stack_size":1}"#,
        r#"{"minecraft:enchantments":{}}"#,
    ] {
        assert_eq!(built(iron, equal, &pickaxe), None, "{equal}");
    }
    for kept in [
        r#"{"minecraft:damage":32}"#,
        r#"{"minecraft:max_damage":100}"#,
        r#"{"!minecraft:damage":{}}"#,
        r#"{"minecraft:custom_data":{keep:87}}"#,
    ] {
        assert_eq!(built(iron, kept, &pickaxe), snbt(kept), "{kept}");
    }
    assert_eq!(
        built(
            iron,
            r#"{"!minecraft:custom_name":{},"minecraft:custom_data":{keep:87}}"#,
            &pickaxe,
        ),
        snbt(r#"{"minecraft:custom_data":{keep:87}}"#)
    );
    assert_eq!(
        built(
            iron,
            r#"{"minecraft:damage":32,"minecraft:max_damage":250,"minecraft:custom_data":{keep:87}}"#,
            &pickaxe,
        ),
        snbt(r#"{"minecraft:damage":32,"minecraft:custom_data":{keep:87}}"#)
    );
    // Raw NBT keeps its tag types, also inside lists and compounds; a typed
    // float default that loads from JSON as an integer still equals the float.
    let raw = prototype(serde_json::json!({
        "minecraft:custom_data": {"k": 1, "l": [1]},
        "minecraft:minimum_attack_charge": 1
    }));
    let stick = "minecraft:stick";
    for kept in [
        r#"{"minecraft:custom_data":{k:1,l:[1b]}}"#,
        r#"{"minecraft:custom_data":{k:1s,l:[1b]}}"#,
        r#"{"minecraft:minimum_attack_charge":0.5f}"#,
    ] {
        assert_eq!(built(stick, kept, &raw), snbt(kept), "{kept}");
    }
    for equal in [
        r#"{"minecraft:custom_data":{k:1b,l:[1b]}}"#,
        r#"{"minecraft:minimum_attack_charge":1.0f}"#,
    ] {
        assert_eq!(built(stick, equal, &raw), None, "{equal}");
    }
    assert!(same_component_value(
        "minecraft:max_damage",
        &Tag::Int(250),
        &Tag::Short(250)
    ));
    assert!(!same_component_value(
        "minecraft:custom_data",
        &Tag::compound([("k", Tag::Int(1))]),
        &Tag::compound([("k", Tag::Byte(1))])
    ));
    // A nested stack's raw NBT stays exact inside an item-carrying component.
    let bundle = |k: Tag| {
        Tag::List(vec![Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            (
                "components",
                Tag::compound([("minecraft:custom_data", Tag::compound([("k", k)]))]),
            ),
        ])])
    };
    assert!(!same_component_value(
        "minecraft:bundle_contents",
        &bundle(Tag::Byte(1)),
        &bundle(Tag::Int(1))
    ));
    // `Codec.INT` reads 250.5f as 250: the prototype's value, so it leaves the patch.
    assert!(same_component_value(
        "minecraft:max_damage",
        &Tag::Float(250.5f32.to_bits()),
        &Tag::Short(250)
    ));
    assert_eq!(
        built(iron, r#"{"minecraft:max_damage":250.5f}"#, &pickaxe),
        None
    );
    assert_eq!(
        built(iron, r#"{"minecraft:max_damage":251.5f}"#, &pickaxe),
        snbt(r#"{"minecraft:max_damage":251.5f}"#)
    );

    // The effective components: the prototype under the patch, removals out.
    let mut removed = ItemStack::new(iron, 1);
    removed
        .data_mut()
        .set_other("!minecraft:damage", Some(Tag::Compound(Default::default())));
    removed
        .data_mut()
        .set_other("minecraft:max_damage", Some(Tag::Int(100)));
    let effective = Tag::Compound(effective_components(&removed, Some(&pickaxe)));
    assert_eq!(effective.get("minecraft:damage"), None);
    assert_eq!(effective.get("minecraft:max_damage"), Some(&Tag::Int(100)));
    assert_eq!(
        effective.get("minecraft:max_stack_size"),
        Some(&Tag::Byte(1))
    );

    // A stick has no durability of its own: its patch's zero and maximum both stay.
    let stick = prototype(serde_json::json!({"minecraft:max_stack_size": 64}));
    let durable = r#"{"minecraft:damage":0,"minecraft:max_damage":20}"#;
    assert_eq!(built("minecraft:stick", durable, &stick), snbt(durable));

    // Runtime-only state survives the rebuild of the patch.
    let mut map = ItemStack::new("minecraft:filled_map", 1);
    map.data_mut()
        .set_other("minecraft:max_stack_size", Some(Tag::Int(64)));
    map.data_mut().map_post_processing = Some(1);
    let filled = prototype(serde_json::json!({"minecraft:max_stack_size": 64}));
    drop_prototype_values(&mut map, &filled);
    assert_eq!(encode_components(&map), None);
    assert_eq!(map.data().and_then(|d| d.map_post_processing), Some(1));
}

/// `ItemEnchantments.equals` compares a level map: the same enchantments in
/// another order are the same component, so the stacks stack, merge and match
/// (and hash alike); another level is still a different component.
#[test]
fn enchantments_compare_as_a_map_whatever_their_order() {
    let hash = |stack: &ItemStack| {
        let mut state = std::collections::hash_map::DefaultHasher::new();
        stack.hash_item_and_components(&mut state);
        state.finish()
    };
    for item in ["minecraft:diamond_sword", "minecraft:enchanted_book"] {
        let enchanted = |levels: &[(&str, u32)]| {
            let mut stack = ItemStack::new(item, 1);
            for (id, level) in levels {
                stack.enchant(id, *level);
            }
            stack
        };
        let a = enchanted(&[("minecraft:sharpness", 5), ("minecraft:unbreaking", 3)]);
        let b = enchanted(&[("minecraft:unbreaking", 3), ("minecraft:sharpness", 5)]);
        // Each keeps the order it was given in, for saving and sending.
        assert_ne!(
            a.crafting_enchantments(),
            b.crafting_enchantments(),
            "{item}"
        );
        assert!(a.same_item_same_components(&b), "{item}");
        assert!(a.matches(&b), "{item}");
        assert_eq!(hash(&a), hash(&b), "{item}");
        let c = enchanted(&[("minecraft:unbreaking", 2), ("minecraft:sharpness", 5)]);
        assert!(!a.same_item_same_components(&c), "{item}");
        let d = enchanted(&[("minecraft:sharpness", 5)]);
        assert!(!a.same_item_same_components(&d), "{item}");
    }
}

/// A list may repeat an id (the vectors are public; two spellings of one id
/// decode to one key). The lookup reads the first entry but the saved map
/// keeps the last, so such a list only equals the very same list, in order.
#[test]
fn a_list_repeating_an_id_only_equals_the_same_list() {
    let hash = |stack: &ItemStack| {
        let mut state = std::collections::hash_map::DefaultHasher::new();
        stack.hash_item_and_components(&mut state);
        state.finish()
    };
    let sword = |levels: &[(&str, u32)]| {
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.data_mut().enchantments = levels.iter().map(|(id, l)| (Arc::from(*id), *l)).collect();
        stack
    };
    let one_five = sword(&[("minecraft:sharpness", 1), ("minecraft:sharpness", 5)]);
    let five_one = sword(&[("minecraft:sharpness", 5), ("minecraft:sharpness", 1)]);
    let one = sword(&[("minecraft:sharpness", 1)]);
    assert!(!one_five.same_item_same_components(&five_one));
    assert!(!one_five.same_item_same_components(&one));
    assert!(!one.same_item_same_components(&one_five));
    let again = sword(&[("minecraft:sharpness", 1), ("minecraft:sharpness", 5)]);
    assert!(one_five.same_item_same_components(&again));
    assert_eq!(hash(&one_five), hash(&again));
}

/// `set_banner_pattern` (and `set_components`) hand a banner's layers over
/// as a component; the renderer and the tooltip read `banner_patterns`, so
/// they have to come out of it.
#[test]
fn a_loot_banner_patterns_component_dresses_the_banner() {
    let mut stack = ItemStack::new("minecraft:white_banner", 1);
    stack.data_mut().set_loot_component(
        "minecraft:banner_patterns",
        &Some(
            horizon_core::json_nbt::json_to_tag(&serde_json::json!([
                {"pattern": "minecraft:stripe_bottom", "color": "red"},
                {"pattern": "minecraft:border", "color": "blue"},
            ]))
            .unwrap(),
        ),
    );
    let layers = &stack.data().expect("a component box").banner_patterns;
    assert_eq!(
        layers,
        &[
            BannerLayer::new("minecraft:stripe_bottom", "red"),
            BannerLayer::new("minecraft:border", "blue"),
        ]
    );
    // A null component takes them off again.
    stack
        .data_mut()
        .set_loot_component("minecraft:banner_patterns", &None);
    assert!(stack.data().is_none_or(|d| d.banner_patterns.is_empty()));
}

/// `set_book_cover` (and `set_components`) hand a written book's content
/// over as a component; the fields the tooltip and the reading screen read
/// have to come out of it, not just sit in `other` unread.
#[test]
fn a_loot_written_book_component_fills_the_book() {
    let mut stack = ItemStack::new("minecraft:written_book", 1);
    stack.data_mut().set_loot_component(
        "minecraft:written_book_content",
        &Some(
            horizon_core::json_nbt::json_to_tag(&serde_json::json!({
                "title": {"raw": "A Guide"},
                "author": "Cartographer",
                "generation": 2,
                "pages": [{"raw": "page one"}, {"raw": "page two"}],
            }))
            .unwrap(),
        ),
    );
    let book = stack
        .data()
        .and_then(|d| d.written.as_ref())
        .expect("content");
    assert_eq!(book.title, "A Guide");
    assert_eq!(book.author, "Cartographer");
    assert_eq!(book.generation, 2);
    assert_eq!(book.pages, ["page one", "page two"]);
    // A null component is no component.
    stack
        .data_mut()
        .set_loot_component("minecraft:written_book_content", &None);
    assert!(stack.data().is_none_or(|d| d.written.is_none()));
}

/// A stack's own `attribute_modifiers` replace its type's whole; a removed
/// component leaves none (`getOrDefault`).
#[test]
fn a_stacks_own_attribute_modifiers_replace_the_types() {
    let entry = |attribute: &str, id: &str, amount: f64, slot: Option<&str>| {
        let mut e = vec![
            ("type", Tag::String(attribute.into())),
            ("id", Tag::String(id.into())),
            ("amount", Tag::Double(amount.to_bits())),
            ("operation", Tag::String("add_value".into())),
        ];
        if let Some(slot) = slot {
            e.push(("slot", Tag::String(slot.into())));
        }
        Tag::compound(e)
    };
    let types = vec![ModifierRow::new(
        "minecraft:attack_damage",
        "minecraft:base_attack_damage",
        6.0,
        "add_value",
        "mainhand",
    )];
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    assert_eq!(&*stack.default_attribute_modifiers_or(&types), &types[..]);
    stack.data_mut().set_other(
        "minecraft:attribute_modifiers",
        Some(Tag::List(vec![
            entry("minecraft:armor", "test:plate", 2.0, Some("chest")),
            entry("minecraft:luck", "test:charm", 1.0, None),
            // No amount: not an entry.
            Tag::compound([("type", Tag::String("minecraft:luck".into()))]),
        ])),
    );
    let own = stack.default_attribute_modifiers_or(&types);
    assert_eq!(
        &*own,
        &[
            ModifierRow::new("minecraft:armor", "test:plate", 2.0, "add_value", "chest"),
            ModifierRow::new("minecraft:luck", "test:charm", 1.0, "add_value", "any"),
        ][..]
    );
    let mut removed = ItemStack::new("minecraft:diamond_sword", 1);
    removed.data_mut().set_other(
        "!minecraft:attribute_modifiers",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(removed.default_attribute_modifiers_or(&types).is_empty());
    // `matches` also compares the count.
    let one = ItemStack::new("minecraft:diamond_sword", 1);
    assert!(one.matches(&ItemStack::new("minecraft:diamond_sword", 1)));
    assert!(!one.matches(&ItemStack::new("minecraft:diamond_sword", 2)));
    assert!(!one.matches(&stack));
}

#[test]
fn an_empty_enchanted_book_patch_is_elided_only_when_saved() {
    let stack = parse_stack(r#"{id:"minecraft:enchanted_book",count:1,components:{"minecraft:stored_enchantments":{}}}"#)
        .unwrap().unwrap();
    let live = components_tag(stack.damage, stack.data());
    assert!(
        live.as_ref()
            .unwrap()
            .get("minecraft:stored_enchantments")
            .is_some()
    );
    assert_eq!(
        crate::item_nbt::item_to_nbt(&stack),
        horizon_core::nbt::parse_snbt(r#"{id:"minecraft:enchanted_book",count:1}"#)
            .unwrap()
            .0,
    );
    assert_eq!(
        components_tag(stack.damage, stack.data()),
        live,
        "saving must not remove live presence"
    );
}

#[test]
fn nondefault_stored_enchantment_patches_are_preserved() {
    for (item, patch) in [
        ("minecraft:book", r#"{"minecraft:stored_enchantments":{}}"#),
        ("minecraft:stone", r#"{"minecraft:stored_enchantments":{}}"#),
        (
            "minecraft:enchanted_book",
            r#"{"minecraft:stored_enchantments":{"minecraft:sharpness":1}}"#,
        ),
        (
            "minecraft:enchanted_book",
            r#"{"!minecraft:stored_enchantments":{}}"#,
        ),
    ] {
        let expected = horizon_core::nbt::parse_snbt(patch).unwrap().0;
        let stack = parse_stack(&format!("{{id:'{item}',count:1,components:{patch}}}"))
            .unwrap()
            .unwrap();
        assert_eq!(encode_components(&stack), Some(expected), "{item}: {patch}");
    }
}

#[test]
fn an_empty_book_patch_keeps_unrelated_components() {
    let stack = parse_stack(r#"{id:"minecraft:enchanted_book",count:1,components:{"minecraft:stored_enchantments":{},"minecraft:custom_data":{keep:7}}}"#).unwrap().unwrap();
    let expected = horizon_core::nbt::parse_snbt(r#"{"minecraft:custom_data":{keep:7}}"#)
        .unwrap()
        .0;
    assert_eq!(encode_components(&stack), Some(expected));
}

#[test]
fn inline_trim_is_modeled_and_saved_without_raw_fallback() {
    let source = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:diamond_chestplate",count:1,components:{"minecraft:custom_data":{keep:284},"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:0b}}}}"#).unwrap().0;
    let decoded = crate::item_nbt::item_from_nbt(&source).unwrap();
    let data = decoded.data().unwrap();
    assert!(
        data.trim.is_some(),
        "inline trim must be adopted into the actual model"
    );
    assert!(data.other("minecraft:trim").is_none(), "not a raw fallback");
    let mut fresh = ItemStack::new("minecraft:diamond_chestplate", 1);
    fresh.data_mut().trim = data.trim.clone();
    fresh.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([("keep", Tag::Int(284))])),
    );
    for stack in [&decoded, &fresh] {
        assert_eq!(
            components_tag(0, stack.data()),
            source.get("components").cloned()
        );
        assert_eq!(crate::item_nbt::item_to_nbt(stack), source);
    }
}
