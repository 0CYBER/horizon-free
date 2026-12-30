#[test]
fn custom_model_data_recipe_decodes_ordered_lists_and_matches_without_allocating() {
    use crate::crafting::{Recipes, ResolvedRecipe, ResolvedSources};
    use horizon_core::nbt::JavaString;
    use horizon_world::loot::PackOverlay;
    use serde_json::json;
    use std::sync::Arc;

    let items = crate::crafting::tests::registry(&["stone", "diamond"]);
    let payload = json!({
        "floats": [16777217, -0.0, 1e40],
        "flags": [0, 0.25, -2],
        "strings": ["", "😀"],
        "colors": [[1, 0, 0], 4294901760i64],
        "ignored": {"arbitrary": true}
    });
    let source = json!({
        "type": "neoforge:components", "items": "minecraft:stone",
        "components": {"minecraft:custom_model_data": payload}
    });
    let ingredient = Ingredient::parse(&source, &items).unwrap();
    let expected = Tag::compound([
        (
            "floats",
            Tag::List(vec![
                Tag::Float(16777216.0f32.to_bits()),
                Tag::Float(0), // JsonOps canonicalizes the integer-valued -0.0 spelling.
                Tag::Float(0x7f800000),
            ]),
        ),
        (
            "flags",
            Tag::List(vec![Tag::Byte(0), Tag::Byte(1), Tag::Byte(1)]),
        ),
        (
            "strings",
            Tag::List(vec![
                Tag::String("".into()),
                Tag::String(JavaString(vec![0xd83d, 0xde00])),
            ]),
        ),
        (
            "colors",
            Tag::List(vec![Tag::Int(-65536), Tag::Int(-65536)]),
        ),
    ]);
    assert_eq!(
        ingredient.shown.as_ref().unwrap()[0]
            .data()
            .unwrap()
            .other("minecraft:custom_model_data"),
        Some(&expected),
    );
    let named = |name: &str, ingredient: serde_json::Value| {
        let file = Arc::new(json!({
            "type": "minecraft:crafting_shaped", "pattern": ["A"],
            "key": {"A": ingredient}, "result": {"id": "minecraft:diamond", "count": 2}
        }));
        ResolvedRecipe {
            name: name.into(),
            file: file.clone(),
            resolved: file,
        }
    };
    let mut sources = ResolvedSources {
        recipes: vec![named("fixture:model", source.clone())],
        ..ResolvedSources::default()
    };
    for (index, invalid) in [
        json!(3),
        json!({"floats": 1}),
        json!({"floats": ["1"]}),
        json!({"flags": ["true"]}),
        json!({"strings": [1]}),
        json!({"colors": [[1, 0]]}),
        json!({"colors": ["red"]}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = source.clone();
        bad["components"]["minecraft:custom_model_data"] = invalid;
        let rule = IngredientRule::Components {
            patch: crate::json_nbt::json_to_compound(bad["components"].as_object().unwrap())
                .unwrap(),
            removed: Vec::new(),
            strict: false,
        };
        let error = components::validate(&rule, &items).unwrap_err();
        assert!(error.contains("minecraft:custom_model_data"), "{error}");
        sources
            .recipes
            .push(named(&format!("fixture:invalid_{index}"), bad));
    }
    let error = Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
        .err()
        .unwrap()
        .to_string();
    for index in 0..7 {
        assert!(error.contains(&format!("invalid_{index}.json")), "{error}");
    }
    sources.recipes.truncate(1);
    let recipes =
        Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
            .unwrap();
    assert_eq!(recipes.crafting.len(), 1);
    let load = load();
    let context = load.loop_context(LoopSide::Server, []);
    let mut stack = ItemStack::new("minecraft:stone", 1);
    stack
        .data_mut()
        .set_other("minecraft:custom_model_data", Some(expected.clone()));
    assert!(recipes.recipe_matches(&context, "fixture:model", &[Some(stack.clone())], 1));
    assert_eq!(recipes.by_type["minecraft:crafting"][0].results[0].count, 2);
    // Raw live numeric widths and RGB vectors compare to the canonical recipe value.
    let mut raw = expected.clone();
    if let Tag::Compound(fields) = &mut raw {
        fields.insert("flags".into(), Tag::LongArray(vec![0, 23, -1]));
        fields.insert(
            "colors".into(),
            Tag::List(vec![Tag::ByteArray(vec![1, 0, 0]), Tag::Long(4294901760)]),
        );
        fields.insert("unknown".into(), Tag::String("ignored".into()));
    }
    stack
        .data_mut()
        .set_other("minecraft:custom_model_data", Some(raw));
    assert!(recipes.recipe_matches(&context, "fixture:model", &[Some(stack.clone())], 1));
    let (_, allocations) = horizon_threads::allocation_probe::measure(|| {
        for _ in 0..100 {
            assert!(std::hint::black_box(ingredient.test_in(&context, &stack)));
        }
    });
    assert_eq!(allocations.calls, 0, "{allocations:?}");
    assert_eq!(allocations.bytes, 0);
    for (field, different) in [
        (
            "floats",
            Tag::List(vec![
                Tag::Float(16777216.0f32.to_bits()),
                Tag::Float(0x80000000),
                Tag::Float(0x7f800000),
            ]),
        ),
        ("flags", Tag::ByteArray(vec![1, 0, 1])),
        (
            "strings",
            Tag::List(vec![Tag::String("😀".into()), Tag::String("".into())]),
        ),
        ("colors", Tag::IntArray(vec![16711680, -65536])),
    ] {
        let mut value = expected.clone();
        if let Tag::Compound(fields) = &mut value {
            fields.insert(field.into(), different);
        }
        stack
            .data_mut()
            .set_other("minecraft:custom_model_data", Some(value));
        assert!(
            !recipes.recipe_matches(&context, "fixture:model", &[Some(stack.clone())], 1),
            "{field}"
        );
    }
    let empty = parse(
        r#"{"type":"neoforge:components","items":"minecraft:stone","components":{"minecraft:custom_model_data":{}}}"#,
        &items,
    );
    stack.data_mut().set_other(
        "minecraft:custom_model_data",
        Some(Tag::compound([
            ("floats", Tag::IntArray(vec![])),
            ("flags", Tag::ByteArray(vec![])),
        ])),
    );
    assert!(empty.test_in(&context, &stack));
    assert!(!empty.test_in(&context, &ItemStack::new("minecraft:stone", 1)));
    // Unpaired UTF-16 surrogates never become replacement characters.
    let special = |units| {
        Tag::compound([
            ("strings", Tag::List(vec![Tag::String(JavaString(units))])),
            ("floats", Tag::List(vec![Tag::Float(0x7fc01234)])),
        ])
    };
    let a = special(vec![0xd800]);
    let canonical = horizon_command::item::decoded_component_value(
        "minecraft:custom_model_data",
        &a,
        &items.component_registry,
    )
    .unwrap();
    assert!(matches!(
        canonical.get("floats"),
        Some(Tag::List(values)) if matches!(
            values.as_slice(),
            [Tag::Float(value)] if f32::from_bits(*value).is_nan()
        )
    ));
    assert!(horizon_items::item_data::custom_model_data::equal(
        &a, &canonical
    ));
    assert!(!horizon_items::item_data::custom_model_data::equal(
        &a,
        &special(vec![0xfffd])
    ));
    for number in [
        Tag::Byte(-1),
        Tag::Short(-1),
        Tag::Int(-1),
        Tag::Long(-1),
        Tag::Float((-1.0f32).to_bits()),
        Tag::Double((-1.0f64).to_bits()),
    ] {
        let value = Tag::compound([("floats", Tag::List(vec![number]))]);
        assert_eq!(
            horizon_command::item::decoded_component_value(
                "minecraft:custom_model_data",
                &value,
                &items.component_registry,
            )
            .unwrap()
            .get("floats"),
            Some(&Tag::List(vec![Tag::Float(0xbf800000)])),
        );
    }
}

#[test]
fn mob_visibility_component_recipe_codec_and_borrowed_matching() {
    let id = "minecraft:mob_visibility";
    let mut items = Items::empty();
    let registry = std::sync::Arc::make_mut(&mut items.component_registry);
    let entities = registry
        .by_registry
        .entry("minecraft:entity_type".into())
        .or_default();
    entities.ids = vec!["minecraft:zombie".into(), "fixture:observer".into()];
    entities.tags = vec!["fixture:observers".into()];
    let default =
        serde_json::json!({"targeting_entity_types":"zombie","visibility":0.5,"ignored":true});
    items.component_defaults = std::sync::Arc::new(std::collections::HashMap::from([(
        "minecraft:stick".into(),
        crate::json_nbt::json_to_compound(serde_json::json!({id:default}).as_object().unwrap())
            .unwrap(),
    )]));
    let load = load();
    let context = load.loop_context(LoopSide::Server, []);
    let root = tempfile::tempdir().unwrap();
    let ingredient = |payload: Value, strict: bool| {
        serde_json::json!({
            "type":"neoforge:components","items":"minecraft:stick",
            "components":{id:payload},"strict":strict
        })
    };
    let recipe = |ingredient: Value| {
        serde_json::json!({
            "type":"minecraft:crafting_shapeless","ingredients":[ingredient],
            "result":{"id":"minecraft:diamond"}
        })
    };
    let valid = [
        serde_json::json!({"targeting_entity_types":[":zombie"],"visibility":0.5}),
        serde_json::json!({"targeting_entity_types":"#fixture:observers","visibility":10}),
        serde_json::json!({"targeting_entity_types":[],"visibility":0}),
        serde_json::json!({"targeting_entity_types":["fixture:observer","zombie","zombie"],"visibility":1}),
    ];
    let invalid = [
        serde_json::json!({}),
        serde_json::json!({"targeting_entity_types":"zombie"}),
        serde_json::json!({"visibility":1}),
        serde_json::json!({"targeting_entity_types":"missing","visibility":1}),
        serde_json::json!({"targeting_entity_types":"#fixture:missing","visibility":1}),
        serde_json::json!({"targeting_entity_types":["#fixture:observers"],"visibility":1}),
        serde_json::json!({"targeting_entity_types":{"id":"zombie"},"visibility":1}),
        serde_json::json!({"targeting_entity_types":"Zombie","visibility":1}),
        serde_json::json!({"targeting_entity_types":["zombie",4],"visibility":1}),
        serde_json::json!({"targeting_entity_types":[],"visibility":-0.5}),
        serde_json::json!({"targeting_entity_types":[],"visibility":10.1}),
        serde_json::json!({"targeting_entity_types":[],"visibility":"1"}),
    ];
    let mut sources = Vec::new();
    for (index, payload) in valid.iter().enumerate() {
        sources.push((
            format!("fixture:valid_{index}"),
            recipe(ingredient(payload.clone(), true)),
        ));
    }
    for (index, payload) in invalid.iter().enumerate() {
        let value = ingredient(payload.clone(), false);
        assert!(Ingredient::parse(&value, &items).is_none());
        let rule = IngredientRule::Components {
            patch: crate::json_nbt::json_to_compound(value["components"].as_object().unwrap())
                .unwrap(),
            removed: Vec::new(),
            strict: false,
        };
        let error = components::validate(&rule, &items).unwrap_err();
        assert!(
            error.contains("component minecraft:mob_visibility:"),
            "{error}"
        );
        sources.push((format!("fixture:invalid_{index}"), recipe(value)));
    }
    sources.push((
        "fixture:unrelated".into(),
        recipe(serde_json::json!("minecraft:apple")),
    ));
    let recipes = crate::crafting::Recipes::from_sources(
        root.path(),
        &items,
        &horizon_world::loot::PackOverlay::NONE,
        sources,
        &load,
    )
    .unwrap();
    assert!(recipes.recipe_matches(
        &context,
        "fixture:unrelated",
        &[Some(ItemStack::new("minecraft:apple", 1))],
        1
    ));
    for index in 0..invalid.len() {
        assert!(
            !recipes
                .crafting
                .iter()
                .any(|(name, _)| name == &format!("fixture:invalid_{index}"))
        );
    }
    let mut stack = ItemStack::new("minecraft:stick", 1);
    assert!(recipes.recipe_matches(&context, "fixture:valid_0", &[Some(stack.clone())], 1));
    for (index, payload) in valid.iter().enumerate() {
        let tag = crate::json_nbt::json_to_tag(payload).unwrap();
        stack.data_mut().set_loot_component(id, &Some(tag));
        assert!(recipes.recipe_matches(
            &context,
            &format!("fixture:valid_{index}"),
            &[Some(stack.clone())],
            1
        ));
        let compiled = Ingredient::parse(&ingredient(payload.clone(), true), &items).unwrap();
        let (_, allocations) = horizon_threads::allocation_probe::measure(|| {
            assert!(compiled.test_in(&context, &stack));
        });
        assert_eq!(allocations.calls, 0, "{allocations:?}");
    }
    // Direct holder order and duplicates are significant; named sets are not lists.
    for payload in [
        serde_json::json!({"targeting_entity_types":["zombie","fixture:observer","zombie"],"visibility":1}),
        serde_json::json!({"targeting_entity_types":["fixture:observer","zombie"],"visibility":1}),
        serde_json::json!({"targeting_entity_types":["fixture:observer","zombie","zombie"],"visibility":0.5}),
        serde_json::json!({"targeting_entity_types":"#fixture:observers","visibility":1}),
    ] {
        stack
            .data_mut()
            .set_loot_component(id, &Some(crate::json_nbt::json_to_tag(&payload).unwrap()));
        assert!(!recipes.recipe_matches(&context, "fixture:valid_3", &[Some(stack.clone())], 1));
    }
    stack.data_mut().set_loot_component(id, &None);
    assert!(recipes.recipe_matches(&context, "fixture:valid_0", &[Some(stack.clone())], 1));
    stack
        .data_mut()
        .set_loot_component("minecraft:item_model", &Some(Tag::String("stick".into())));
    assert!(!recipes.recipe_matches(&context, "fixture:valid_0", &[Some(stack.clone())], 1));
    let loose = Ingredient::parse(&ingredient(valid[0].clone(), false), &items).unwrap();
    assert!(loose.test_in(&context, &stack));
    let removal = Ingredient::parse(
        &serde_json::json!({
            "type":"neoforge:components","items":"minecraft:stick",
            "components":{"!minecraft:mob_visibility":{}}
        }),
        &items,
    )
    .unwrap();
    assert!(!removal.test_in(&context, &stack));
    let patch = Tag::compound([(
        "!minecraft:mob_visibility",
        Tag::Compound(Default::default()),
    )]);
    (_, stack.extra) = crate::item_data::decode_components(Some(&patch));
    assert!(removal.test_in(&context, &stack));
    assert!(!loose.test_in(&context, &stack));
    for value in [
        Tag::Float((-0.0_f32).to_bits()),
        Tag::Float(f32::NAN.to_bits()),
        Tag::Float(f32::INFINITY.to_bits()),
        Tag::Double(f64::NEG_INFINITY.to_bits()),
    ] {
        let payload = Tag::compound([
            ("targeting_entity_types", Tag::List(Vec::new())),
            ("visibility", value),
        ]);
        assert!(
            horizon_command::item::decoded_component_value(id, &payload, &items.component_registry)
                .is_err()
        );
    }
    for units in [vec![0xd800], vec![0xdc00], vec![0xd83d, 0xde00]] {
        let payload = Tag::compound([
            (
                "targeting_entity_types",
                Tag::String(horizon_core::nbt::JavaString(units)),
            ),
            ("visibility", Tag::Int(1)),
        ]);
        assert!(
            horizon_command::item::decoded_component_value(id, &payload, &items.component_registry)
                .is_err()
        );
    }
    // Java Number.floatValue narrows before validating; unknown fields are ignored.
    let payload = Tag::compound([
        ("targeting_entity_types", Tag::String(":zombie".into())),
        ("visibility", Tag::Double(0.50000000001_f64.to_bits())),
        ("ignored", Tag::Int(9)),
    ]);
    let canonical =
        horizon_command::item::decoded_component_value(id, &payload, &items.component_registry)
            .unwrap();
    assert_eq!(
        canonical.get("visibility"),
        Some(&Tag::Float(0.5_f32.to_bits()))
    );
    stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_loot_component(id, &Some(payload));
    let (_, allocations) = horizon_threads::allocation_probe::measure(|| {
        assert!(loose.test_in(&context, &stack));
    });
    assert_eq!(allocations.calls, 0, "{allocations:?}");
    for targets in [
        Tag::ByteArray(Vec::new()),
        Tag::IntArray(Vec::new()),
        Tag::LongArray(Vec::new()),
    ] {
        let payload = Tag::compound([
            ("targeting_entity_types", targets),
            ("visibility", Tag::Byte(0)),
        ]);
        let canonical =
            horizon_command::item::decoded_component_value(id, &payload, &items.component_registry)
                .unwrap();
        assert_eq!(
            canonical.get("targeting_entity_types"),
            Some(&Tag::List(Vec::new()))
        );
    }
    for visibility in [
        Tag::Byte(1),
        Tag::Short(1),
        Tag::Int(1),
        Tag::Long(1),
        Tag::Float(1.0_f32.to_bits()),
        Tag::Double(1.0_f64.to_bits()),
    ] {
        let payload = Tag::compound([
            (
                "targeting_entity_types",
                Tag::String("fixture:observer".into()),
            ),
            ("visibility", visibility),
        ]);
        let canonical =
            horizon_command::item::decoded_component_value(id, &payload, &items.component_registry)
                .unwrap();
        assert_eq!(
            canonical.get("visibility"),
            Some(&Tag::Float(1.0_f32.to_bits()))
        );
    }
    // Exercise the production catalog boundary: content entity rows plus the
    // active pack's tags, then a fresh load after that registry snapshot changes.
    std::fs::write(root.path().join("items.json"), r#"{"minecraft:stick":{}}"#).unwrap();
    std::fs::write(
        root.path().join("entity-types.json"),
        r#"{"fixture:observer":{}}"#,
    )
    .unwrap();
    let defaults = horizon_world::item_defaults::read(root.path()).unwrap();
    let files = vec![(
        "tags/fixture:entity_type/observers".into(),
        vec![br#"{"values":["fixture:observer"]}"#.to_vec()],
    )];
    let overlay = horizon_world::loot::PackOverlay {
        files: &files,
        ..horizon_world::loot::PackOverlay::NONE
    };
    let active = Items::tags_only(root.path(), &overlay, &defaults).unwrap();
    let custom = ingredient(
        serde_json::json!({"targeting_entity_types":"fixture:observer","visibility":1}),
        false,
    );
    let named = ingredient(
        serde_json::json!({"targeting_entity_types":"#fixture:observers","visibility":1}),
        false,
    );
    let active_recipes = crate::crafting::Recipes::from_sources(
        root.path(),
        &active,
        &overlay,
        vec![
            ("fixture:custom".into(), recipe(custom.clone())),
            ("fixture:named".into(), recipe(named.clone())),
        ],
        &load,
    )
    .unwrap();
    let mut candidate = ItemStack::new("minecraft:stick", 1);
    candidate.data_mut().set_loot_component(
        id,
        &Some(Tag::compound([
            (
                "targeting_entity_types",
                Tag::String("fixture:observer".into()),
            ),
            ("visibility", Tag::Int(1)),
        ])),
    );
    assert!(active_recipes.recipe_matches(
        &context,
        "fixture:custom",
        &[Some(candidate.clone())],
        1
    ));
    assert!(!active_recipes.recipe_matches(
        &context,
        "fixture:named",
        &[Some(candidate.clone())],
        1
    ));
    candidate.data_mut().set_loot_component(
        id,
        &Some(Tag::compound([
            (
                "targeting_entity_types",
                Tag::String("#fixture:observers".into()),
            ),
            ("visibility", Tag::Int(1)),
        ])),
    );
    assert!(active_recipes.recipe_matches(
        &context,
        "fixture:named",
        &[Some(candidate.clone())],
        1
    ));
    std::fs::write(
        root.path().join("entity-types.json"),
        r#"{"fixture:replacement":{}}"#,
    )
    .unwrap();
    let refreshed = Items::tags_only(
        root.path(),
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();
    let replacement = ingredient(
        serde_json::json!({"targeting_entity_types":"fixture:replacement","visibility":1}),
        false,
    );
    let refreshed_recipes = crate::crafting::Recipes::from_sources(
        root.path(),
        &refreshed,
        &horizon_world::loot::PackOverlay::NONE,
        vec![
            ("fixture:custom".into(), recipe(custom)),
            ("fixture:named".into(), recipe(named)),
            ("fixture:replacement".into(), recipe(replacement)),
        ],
        &load,
    )
    .unwrap();
    candidate.data_mut().set_loot_component(
        id,
        &Some(Tag::compound([
            (
                "targeting_entity_types",
                Tag::String("fixture:replacement".into()),
            ),
            ("visibility", Tag::Int(1)),
        ])),
    );
    assert!(!refreshed_recipes.recipe_matches(
        &context,
        "fixture:custom",
        &[Some(candidate.clone())],
        1
    ));
    assert!(!refreshed_recipes.recipe_matches(
        &context,
        "fixture:named",
        &[Some(candidate.clone())],
        1
    ));
    assert!(refreshed_recipes.recipe_matches(
        &context,
        "fixture:replacement",
        &[Some(candidate)],
        1
    ));
}

#[test]
fn recipes_component_cooking_decodes_keys_and_matches_without_allocations() {
    use crate::crafting::Recipes;
    use horizon_world::loot::PackOverlay;
    use serde_json::json;

    let mut items = Items::empty();
    items.component_defaults = std::sync::Arc::new(std::collections::HashMap::from([(
        "minecraft:knowledge_book".into(),
        crate::json_nbt::json_to_compound(
            json!({"minecraft:recipes":["minecraft:unregistered/path","fixture:custom","unregistered/path","minecraft:"]})
                .as_object()
                .unwrap(),
        )
        .unwrap(),
    )]));
    let load = load();
    let context = load.loop_context(LoopSide::Server, []);
    let root = tempfile::tempdir().unwrap();
    let ingredient = |payload: serde_json::Value, strict| {
        json!({"type":"neoforge:components","items":"minecraft:knowledge_book",
            "components":{"minecraft:recipes":payload},"strict":strict})
    };
    let recipe = |ingredient: serde_json::Value| {
        json!({"type":"minecraft:smelting","ingredient":ingredient,
            "result":{"id":"minecraft:diamond"},"experience":0.0,"cookingtime":20})
    };
    let valid = ingredient(
        json!([
            "unregistered/path",
            "fixture:custom",
            ":unregistered/path",
            ""
        ]),
        false,
    );
    let mut sources = vec![("fixture:recipes".into(), recipe(valid.clone()))];
    for (index, payload) in [
        json!("unregistered/path"),
        json!({}),
        json!({"recipes":[]}),
        json!([{"id":"minecraft:stone"}]),
        json!([5]),
        json!([0.5]),
        json!(["valid", "Minecraft:invalid"]),
        json!(["minecraft:Uppercase"]),
        json!(["bad namespace:path"]),
        json!(["..:path"]),
        json!(["a:b:c"]),
        json!(["#minecraft:tag"]),
    ]
    .into_iter()
    .enumerate()
    {
        let invalid = ingredient(payload, false);
        assert!(Ingredient::parse(&invalid, &items).is_none());
        let rule = IngredientRule::Components {
            patch: crate::json_nbt::json_to_compound(invalid["components"].as_object().unwrap())
                .unwrap(),
            removed: Vec::new(),
            strict: false,
        };
        let error = components::validate(&rule, &items).unwrap_err();
        assert!(error.contains("component minecraft:recipes:"), "{error}");
        sources.push((format!("fixture:refused_{index}"), recipe(invalid)));
    }
    let recipes =
        Recipes::from_sources(root.path(), &items, &PackOverlay::NONE, sources, &load).unwrap();
    let check = |recipes: &Recipes, stack: &ItemStack, expected| {
        // Build the cooking index once; only candidate matching is allocation-free.
        let _ = recipes.cook(&context, "minecraft:smelting", stack);
        let (found, allocations) = horizon_threads::allocation_probe::measure(|| {
            recipes.cook(&context, "minecraft:smelting", stack)
        });
        assert_eq!(allocations.calls, 0, "{allocations:?}");
        assert_eq!(found.is_some(), expected);
        if let Some(found) = found {
            assert_eq!(found.id, "fixture:recipes");
            assert_eq!(found.result.item.as_ref(), "minecraft:diamond");
        }
    };
    let mut stack = ItemStack::new("minecraft:knowledge_book", 1);
    check(&recipes, &stack, true);
    assert_eq!(
        recipes.cooking.len(),
        1,
        "invalid recipes alone are omitted"
    );
    let parsed = Ingredient::parse(&valid, &items).unwrap();
    assert_eq!(
        parsed.shown.as_ref().unwrap()[0]
            .data()
            .unwrap()
            .other("minecraft:recipes"),
        Some(&Tag::List(vec![
            Tag::String("minecraft:unregistered/path".into()),
            Tag::String("fixture:custom".into()),
            Tag::String("minecraft:unregistered/path".into()),
            Tag::String("minecraft:".into()),
        ])),
    );
    for (payload, matches) in [
        (
            json!([
                "unregistered/path",
                "fixture:custom",
                ":unregistered/path",
                ":"
            ]),
            true,
        ),
        (
            json!([
                "minecraft:unregistered/path",
                "fixture:custom",
                "unregistered/path",
                "minecraft:"
            ]),
            true,
        ),
        (
            json!([
                "fixture:custom",
                "unregistered/path",
                "unregistered/path",
                ""
            ]),
            false,
        ),
        (json!(["unregistered/path", "fixture:custom", ""]), false),
        (
            json!([
                "unregistered/path",
                "fixture:custom",
                "unregistered/path",
                "",
                "extra"
            ]),
            false,
        ),
        (
            json!([
                "unregistered/path",
                "fixture:other",
                "unregistered/path",
                ""
            ]),
            false,
        ),
        (
            json!([
                "Minecraft:unregistered/path",
                "fixture:custom",
                "unregistered/path",
                ""
            ]),
            false,
        ),
        (json!([]), false),
        (json!([{"id":"unregistered/path"}]), false),
    ] {
        let value = crate::json_nbt::json_to_tag(&payload).unwrap();
        stack
            .data_mut()
            .set_loot_component("minecraft:recipes", &Some(value));
        check(&recipes, &stack, matches);
    }
    let load_one = |ingredient| {
        Recipes::from_sources(
            root.path(),
            &items,
            &PackOverlay::NONE,
            vec![("fixture:recipes".into(), recipe(ingredient))],
            &load,
        )
        .unwrap()
    };
    stack
        .data_mut()
        .set_loot_component("minecraft:recipes", &None);
    let strict = load_one(ingredient(
        json!([
            "unregistered/path",
            "fixture:custom",
            "unregistered/path",
            "minecraft:"
        ]),
        true,
    ));
    check(&strict, &stack, true);
    stack.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([] as [(&str, Tag); 0])),
    );
    check(&strict, &stack, false);
    check(&recipes, &stack, true);
    stack.data_mut().set_other("minecraft:custom_data", None);
    stack.data_mut().set_other(
        "!minecraft:recipes",
        Some(Tag::compound([] as [(&str, Tag); 0])),
    );
    check(&recipes, &stack, false);
    let absent = load_one(
        json!({"type":"neoforge:components","items":"minecraft:knowledge_book",
        "components":{"!minecraft:recipes":{}}}),
    );
    check(&absent, &stack, true);
    stack.data_mut().set_other("!minecraft:recipes", None);
    check(&absent, &stack, false);
    let empty = load_one(ingredient(json!([]), false));
    check(&empty, &stack, false);
    for value in [
        Tag::List(vec![]),
        Tag::ByteArray(vec![]),
        Tag::IntArray(vec![]),
        Tag::LongArray(vec![]),
    ] {
        assert_eq!(
            horizon_command::item::decoded_component_value(
                "minecraft:recipes",
                &value,
                &items.component_registry,
            )
            .unwrap(),
            Tag::List(vec![]),
        );
        stack
            .data_mut()
            .set_loot_component("minecraft:recipes", &Some(value));
        check(&empty, &stack, true);
        check(&absent, &stack, false);
    }
    for value in [
        Tag::ByteArray(vec![0]),
        Tag::IntArray(vec![0]),
        Tag::LongArray(vec![0]),
        Tag::List(vec![Tag::String(horizon_core::nbt::JavaString(vec![
            0xd800,
        ]))]),
        Tag::List(vec![Tag::String(horizon_core::nbt::JavaString(vec![
            0xdc00,
        ]))]),
        Tag::List(vec![Tag::String(horizon_core::nbt::JavaString(vec![
            0xd83d, 0xde00,
        ]))]),
    ] {
        assert!(
            horizon_command::item::decoded_component_value(
                "minecraft:recipes",
                &value,
                &items.component_registry,
            )
            .is_err(),
        );
    }
    stack.count = 0;
    check(&empty, &stack, false);
}
