use super::*;
use serde_json::json;

#[test]
fn identifier_adds_default_namespace() {
    assert_eq!(identifier("stone").unwrap(), "minecraft:stone");
    assert_eq!(identifier("a:b").unwrap(), "a:b");
}

#[test]
fn positive_modulo_wraps_negatives() {
    assert!((positive_modulo(-0.25, 1.0) - 0.75).abs() < 1e-6);
    assert!((positive_modulo(1.5, 1.0) - 0.5).abs() < 1e-6);
}

#[test]
fn display_context_names_round_trip() {
    for name in ["gui", "ground", "fixed", "head"] {
        assert_eq!(DisplayContext::by_name(name).unwrap().name(), name);
    }
}

#[test]
fn custom_condition_is_evaluated_per_stack_at_branch_selection() {
    struct Env;
    impl ItemEnv for Env {
        fn item_model_property(&self, property: &str, stack: &StackView) -> bool {
            assert_eq!(property, "example:charged");
            stack.count > 1 && stack.patch.get("example:charged") == Some(&Some(Value::Bool(true)))
        }
    }
    let definition = ClientItem::from_json(
        r#"{"model":{
        "type":"minecraft:condition", "property":"example:charged",
        "on_true":{"type":"minecraft:model","model":"example:item/charged"},
        "on_false":{"type":"minecraft:model","model":"example:item/idle"}
    }}"#,
    )
    .unwrap();
    let mut models = ItemModels::default();
    models.definitions.insert("example:tool".into(), definition);
    Arc::make_mut(&mut models.prototypes).insert(
        "example:tool".into(),
        serde_json::json!({"minecraft:item_model": "example:tool"}),
    );
    let context = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 0,
    };
    let mut stack = StackView::new("example:tool", 1);
    let chosen = |stack: &StackView, env: &dyn ItemEnv| {
        let resolved = models.resolve(stack, &context, env);
        assert_eq!(resolved.layers.len(), 1);
        let LayerContent::Model { model } = &resolved.layers[0].content else {
            panic!("expected model leaf")
        };
        model.clone()
    };
    assert_eq!(chosen(&stack, &NoEnv), "example:item/idle");
    assert_eq!(chosen(&stack, &Env), "example:item/idle");
    stack
        .patch
        .insert("example:charged".into(), Some(Value::Bool(true)));
    assert_eq!(chosen(&stack, &Env), "example:item/idle");
    stack.count = 2;
    assert_eq!(chosen(&stack, &Env), "example:item/charged");
    assert_eq!(chosen(&stack, &NoEnv), "example:item/idle");
    stack.patch.insert("example:charged".into(), None);
    assert_eq!(chosen(&stack, &Env), "example:item/idle");
}

#[test]
fn custom_condition_validates_its_name_and_both_branches() {
    let node = |property: &str, on_true: Value| {
        ItemModelNode::decode(&serde_json::json!({
            "type": "minecraft:condition", "property": property,
            "on_true": on_true, "on_false": {"type": "minecraft:empty"}
        }))
    };
    let empty = serde_json::json!({"type": "minecraft:empty"});
    for name in [
        "minecraft:unknown",
        "unknown",
        "example:Bad",
        "bad name:charged",
    ] {
        assert!(node(name, empty.clone()).is_err(), "{name}");
    }
    assert!(node("example:charged", Value::Null).is_err());
    assert!(matches!(
        node("minecraft:damaged", empty.clone()).unwrap(),
        ItemModelNode::Condition {
            property: ConditionProperty::Damaged,
            ..
        }
    ));
    assert!(matches!(node("example:charged", empty).unwrap(),
        ItemModelNode::Condition { property: ConditionProperty::Custom(name), .. } if name == "example:charged"));
}

#[test]
fn a_mods_tint_source_is_untinted_and_an_unknown_vanilla_one_fails() {
    let tint = |json: &str| TintSource::decode(&serde_json::from_str(json).unwrap());
    assert_eq!(
        tint(r#"{"type":"ae2:storage_cell_state"}"#).unwrap(),
        TintSource::Constant(-1)
    );
    assert!(tint(r#"{"type":"minecraft:nonsense"}"#).is_err());
}

/// #22148's pack: a range dispatch on `custom_model_data` selects its boat model for a
/// `fixed` (item display) stack. Vanilla's `RGB_COLOR_CODEC` keeps int defaults raw
/// (only the float-array form gains alpha 255), and the dye/firework sources return
/// that stored default unchanged — so the resolver's tints are exactly
/// `[16777215, 7]`. The alpha-0 tint is the renderer's to absorb (cutout items test
/// texture alpha before tint), not a reason to rewrite the tint here.
#[test]
fn rgb_int_tint_defaults_stay_raw_at_the_selected_custom_model() {
    let definition = ClientItem::from_json(
        r#"{"model":{
        "type":"minecraft:range_dispatch","property":"minecraft:custom_model_data","index":0,
        "fallback":{"type":"minecraft:model","model":"minecraft:item/leather_horse_armor","tints":[{"type":"minecraft:dye","default":-6265536}]},
        "entries":[{"threshold":13.0,"model":{"type":"minecraft:model","model":"minecraft:boat/ae86","tints":[{"type":"minecraft:dye","default":16777215},{"type":"minecraft:firework","default":7}]}}]
    }}"#,
    )
    .unwrap();
    let mut models = ItemModels::default();
    models
        .definitions
        .insert("example:horse_armor".into(), definition);
    Arc::make_mut(&mut models.prototypes).insert(
        "example:horse_armor".into(),
        json!({"minecraft:item_model": "example:horse_armor"}),
    );
    let context = Context {
        display: DisplayContext::Fixed,
        owner: None,
        level: None,
        seed: 0,
    };
    let mut stack = StackView::new("example:horse_armor", 1);
    stack.patch.insert(
        "minecraft:custom_model_data".into(),
        Some(json!({"floats": [13.0]})),
    );
    let resolved = models.resolve(&stack, &context, &NoEnv);
    assert_eq!(resolved.layers.len(), 1);
    let LayerContent::Model { model } = &resolved.layers[0].content else {
        panic!("expected model leaf")
    };
    assert_eq!(model, "minecraft:boat/ae86");
    assert_eq!(resolved.layers[0].tints, [16777215, 7]);
}

#[test]
fn registered_range_property_thresholds_on_the_mods_number_per_stack() {
    struct Env;
    impl ItemEnv for Env {
        fn item_model_range_property(&self, property: &str, stack: &StackView) -> f32 {
            assert_eq!(property, "rangetest:fill");
            stack.count as f32 / 10.0
        }
    }
    let kept = register_range_properties(vec![
        "rangetest:fill".into(),
        "minecraft:damage".into(),
        "unnamespaced".into(),
        "rangetest:Bad".into(),
    ]);
    assert_eq!(kept, ["rangetest:fill"]);
    assert!(register_range_properties(vec!["rangetest:fill".into()]).is_empty());
    let json = r#"{"model":{
        "type":"minecraft:range_dispatch", "property":"rangetest:fill", "scale":2.0,
        "entries":[
            {"threshold":1.0,"model":{"type":"minecraft:model","model":"rangetest:item/full"}},
            {"threshold":0.5,"model":{"type":"minecraft:model","model":"rangetest:item/half"}}
        ],
        "fallback":{"type":"minecraft:model","model":"rangetest:item/empty"}
    }}"#;
    let context = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 0,
    };
    // A resource reload decodes the definition again; the property stays the mod's.
    for _reload in 0..2 {
        let mut models = ItemModels::default();
        models.definitions.insert(
            "rangetest:cell".into(),
            ClientItem::from_json(json).unwrap(),
        );
        Arc::make_mut(&mut models.prototypes).insert(
            "rangetest:cell".into(),
            serde_json::json!({"minecraft:item_model": "rangetest:cell"}),
        );
        let chosen = |count: i32, env: &dyn ItemEnv| {
            let resolved = models.resolve(&StackView::new("rangetest:cell", count), &context, env);
            let LayerContent::Model { model } = &resolved.layers[0].content else {
                panic!("expected model leaf")
            };
            model.clone()
        };
        // Scaled by 2: 0.2 -> 0.4, 0.3 -> 0.6, 0.5 -> 1.0.
        assert_eq!(chosen(2, &Env), "rangetest:item/empty");
        assert_eq!(chosen(3, &Env), "rangetest:item/half");
        assert_eq!(chosen(5, &Env), "rangetest:item/full");
        assert_eq!(chosen(5, &NoEnv), "rangetest:item/empty");
    }
}

#[test]
fn registered_tint_source_colours_each_stack_from_its_entry() {
    struct Env;
    impl ItemEnv for Env {
        fn item_tint_source(
            &self,
            source: &str,
            config: &horizon_core::nbt::Tag,
            stack: &StackView,
        ) -> i32 {
            assert_eq!(source, "tinttest:charge");
            match stack.count {
                1 => match config.get("default") {
                    Some(horizon_core::nbt::Tag::Int(v)) => *v,
                    _ => panic!("expected integer default"),
                },
                _ => 0xFF11_2233_u32 as i32,
            }
        }
    }
    let kept = register_tint_sources(vec![
        "tinttest:charge".into(),
        "minecraft:dye".into(),
        "unnamespaced".into(),
    ]);
    assert_eq!(kept, ["tinttest:charge"]);
    assert!(register_tint_sources(vec!["tinttest:charge".into()]).is_empty());
    assert!(ClientItem::from_json(r#"{"model":{"type":"minecraft:model","model":"tinttest:item/grey","tints":[{"type":"tinttest:charge","bad":null}]}}"#).is_err());
    let json = r#"{"model":{
        "type":"minecraft:model", "model":"tinttest:item/grey",
        "tints":[
            {"type":"tinttest:charge","default":-5614336},
            {"type":"tinttest:unregistered"},
            {"type":"minecraft:constant","value":255}
        ]
    }}"#;
    let mut models = ItemModels::default();
    models
        .definitions
        .insert("tinttest:grey".into(), ClientItem::from_json(json).unwrap());
    let context = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 0,
    };
    let tints = |count: i32, env: &dyn ItemEnv| {
        let mut stack = StackView::new("tinttest:grey", count);
        stack.patch.insert(
            "minecraft:item_model".into(),
            Some(serde_json::json!("tinttest:grey")),
        );
        models.resolve(&stack, &context, env).layers[0]
            .tints
            .clone()
    };
    let blue = 0xFF00_00FF_u32 as i32;
    assert_eq!(tints(1, &Env), [-5614336, -1, blue]);
    assert_eq!(tints(2, &Env), [0xFF11_2233_u32 as i32, -1, blue]);
    // With no mod answering, the entry draws white.
    assert_eq!(tints(1, &NoEnv), [-1, -1, blue]);
}

#[test]
fn registered_select_property_picks_the_case_the_mod_answers_per_stack() {
    struct Env;
    impl ItemEnv for Env {
        fn item_model_select_property(&self, property: &str, stack: &StackView) -> Option<String> {
            assert_eq!(property, "selecttest:mode");
            match stack.count {
                1 => Some("dig".into()),
                2 => Some("build".into()),
                3 => Some("unlisted".into()),
                _ => None,
            }
        }
    }
    let kept = register_select_properties(vec![
        "selecttest:mode".into(),
        "minecraft:main_hand".into(),
        "unnamespaced".into(),
    ]);
    assert_eq!(kept, ["selecttest:mode"]);
    assert!(register_select_properties(vec!["selecttest:mode".into()]).is_empty());
    // A when value of a mod's property is a string; another value is refused, as vanilla's codec does.
    assert!(
        ItemModelNode::decode(&serde_json::json!({
            "type": "minecraft:select", "property": "selecttest:mode",
            "cases": [{"when": 1, "model": {"type": "minecraft:empty"}}]
        }))
        .is_err()
    );
    let json = r#"{"model":{
        "type":"minecraft:select", "property":"selecttest:mode",
        "cases":[
            {"when":"dig","model":{"type":"minecraft:model","model":"selecttest:item/dig"}},
            {"when":["build","place"],"model":{"type":"minecraft:model","model":"selecttest:item/build"}}
        ],
        "fallback":{"type":"minecraft:model","model":"selecttest:item/idle"}
    }}"#;
    let context = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 0,
    };
    // A resource reload decodes the definition again; the property stays the mod's.
    for _reload in 0..2 {
        let mut models = ItemModels::default();
        models.definitions.insert(
            "selecttest:tool".into(),
            ClientItem::from_json(json).unwrap(),
        );
        Arc::make_mut(&mut models.prototypes).insert(
            "selecttest:tool".into(),
            serde_json::json!({"minecraft:item_model": "selecttest:tool"}),
        );
        let chosen = |count: i32, env: &dyn ItemEnv| {
            let resolved = models.resolve(&StackView::new("selecttest:tool", count), &context, env);
            let LayerContent::Model { model } = &resolved.layers[0].content else {
                panic!("expected model leaf")
            };
            model.clone()
        };
        assert_eq!(chosen(1, &Env), "selecttest:item/dig");
        assert_eq!(chosen(2, &Env), "selecttest:item/build");
        assert_eq!(chosen(3, &Env), "selecttest:item/idle");
        assert_eq!(chosen(4, &Env), "selecttest:item/idle");
        assert_eq!(chosen(1, &NoEnv), "selecttest:item/idle");
    }
}

#[test]
fn a_patched_stack_reads_its_patch_over_its_items_defaults() {
    let mut models = ItemModels::default();
    Arc::make_mut(&mut models.prototypes).insert(
        "minecraft:diamond_sword".into(),
        json!({"minecraft:item_model": "minecraft:diamond_sword", "minecraft:max_damage": 1561, "minecraft:rarity": "common"}),
    );
    let mut stack = StackView::new("minecraft:diamond_sword", 1);
    stack.patch.insert(
        "minecraft:enchantments".into(),
        Some(json!({"minecraft:sharpness": 5})),
    );
    stack
        .patch
        .insert("minecraft:rarity".into(), Some(json!("rare")));
    stack.patch.insert("minecraft:max_damage".into(), None);
    let view = models.components_view(&stack);
    assert_eq!(view.get("minecraft:rarity"), Some(&json!("rare")));
    assert_eq!(view.get("minecraft:max_damage"), None, "a removed default");
    assert_eq!(
        view.get("minecraft:item_model"),
        Some(&json!("minecraft:diamond_sword"))
    );
    assert!(view.contains_key("minecraft:enchantments"));
    assert!(!view.contains_key("minecraft:custom_name"));
    // Every key reads as the merged map has it.
    let merged = models.components(&stack);
    for key in [
        "minecraft:rarity",
        "minecraft:max_damage",
        "minecraft:item_model",
        "minecraft:enchantments",
        "minecraft:custom_name",
    ] {
        assert_eq!(view.get(key), merged.get(key), "{key}");
    }
    assert_eq!(view.to_map(), *merged);
}

/// A node of a registered type draws, per stack, the named `models` its mod answers, in the
/// mod's order, under the node's transformation; a name the node doesn't have draws nothing, and
/// with no mod answering the node draws nothing.
#[test]
fn registered_node_draws_the_models_the_mod_answers_per_stack() {
    struct Env;
    impl ItemEnv for Env {
        fn item_model_update(
            &self,
            kind: &str,
            config: &horizon_core::nbt::Tag,
            stack: &StackView,
            ctx: &Context,
            models: &mut Vec<String>,
        ) {
            assert_eq!(kind, "nodetest:charge");
            if ctx.display == DisplayContext::Ground {
                models.push("full".to_owned());
                return;
            }
            assert_eq!(config.get("glow"), Some(&horizon_core::nbt::Tag::Byte(1)));
            let names: &[&str] = match stack.count {
                1 => &["empty"],
                2 => &["full", "empty"],
                _ => &["absent"],
            };
            models.extend(names.iter().map(|name| (*name).to_owned()));
        }
    }
    assert_eq!(
        register_item_models(vec![
            "nodetest:charge".into(),
            "minecraft:charge".into(),
            "unnamespaced".into(),
        ]),
        ["nodetest:charge"]
    );
    let json = r#"{"model":{"type":"nodetest:charge","glow":true,
        "transformation":{"translation":[1,0,0],"left_rotation":[0,0,0,1],"scale":[1,1,1],"right_rotation":[0,0,0,1]},
        "models":{
            "empty":{"type":"minecraft:model","model":"nodetest:item/empty"},
            "full":{"type":"minecraft:model","model":"nodetest:item/full"}
        }}}"#;
    let definition = ClientItem::from_json(json).unwrap();
    let mut dependencies = Vec::new();
    definition.model.dependencies(&mut dependencies);
    dependencies.sort();
    assert_eq!(dependencies, ["nodetest:item/empty", "nodetest:item/full"]);
    let mut models = ItemModels::default();
    models
        .definitions
        .insert("nodetest:cell".into(), definition);
    let context = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 0,
    };
    let drawn = |count: i32, env: &dyn ItemEnv| {
        let mut stack = StackView::new("nodetest:cell", count);
        stack.patch.insert(
            "minecraft:item_model".into(),
            Some(serde_json::json!("nodetest:cell")),
        );
        models
            .resolve(&stack, &context, env)
            .layers
            .iter()
            .map(|layer| match &layer.content {
                LayerContent::Model { model } => (model.clone(), layer.transform.0[3][0]),
                other => panic!("not a model layer: {other:?}"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(drawn(1, &Env), [("nodetest:item/empty".to_owned(), 1.0)]);
    assert_eq!(
        drawn(2, &Env),
        [
            ("nodetest:item/full".to_owned(), 1.0),
            ("nodetest:item/empty".to_owned(), 1.0)
        ]
    );
    assert!(drawn(3, &Env).is_empty(), "a name the node lacks");
    // The surroundings reach the mod: on the ground the same stack draws `full`.
    let ground = Context {
        display: DisplayContext::Ground,
        ..context.clone()
    };
    let mut stack = StackView::new("nodetest:cell", 1);
    stack.patch.insert(
        "minecraft:item_model".into(),
        Some(serde_json::json!("nodetest:cell")),
    );
    let layers = models.resolve(&stack, &ground, &Env).layers;
    assert!(matches!(&layers[..], [layer] if matches!(&layer.content,
        LayerContent::Model { model } if model == "nodetest:item/full")));
    assert!(drawn(1, &NoEnv).is_empty(), "no mod answers");
}

#[test]
fn a_head_model_names_a_skull_kind_only_once_a_mod_registers_it() {
    let head = |kind: &str| SpecialModel::decode(&json!({"type": "minecraft:head", "kind": kind}));
    // Before registration a mod's kind is refused, as an unknown vanilla kind is.
    assert!(head("skulltest:goblin").is_err());
    assert!(head("goblin").is_err());
    let kept = register_skull_kinds(vec![
        "skulltest:goblin".into(),
        "minecraft:goblin".into(),
        "zombie".into(),
        "skulltest:goblin".into(),
    ]);
    // Vanilla's namespace, an unnamespaced name and a second registration are left out.
    assert_eq!(kept, ["skulltest:goblin"]);
    assert!(register_skull_kinds(vec!["skulltest:goblin".into()]).is_empty());
    assert!(is_skull_kind("skulltest:goblin"));
    assert!(!is_skull_kind("minecraft:goblin"));
    let goblin = head("skulltest:goblin").unwrap();
    assert!(matches!(&goblin.kind, SpecialKind::Head { kind, .. } if kind == "skulltest:goblin"));
    assert_eq!(goblin.to_json()["kind"], "skulltest:goblin");
    assert!(head("minecraft:goblin").is_err());
    assert!(head("skulltest:orc").is_err());
    // Vanilla's kinds are unchanged.
    assert!(head("zombie").is_ok());
}

#[test]
fn last_index_less_or_equal_linear_and_binary() {
    use super::last_index_less_or_equal;
    let make = |thresholds: &[f32]| -> Vec<(f32, ItemModelNode)> {
        thresholds
            .iter()
            .map(|&t| (t, ItemModelNode::Empty))
            .collect()
    };

    // Empty
    assert_eq!(last_index_less_or_equal(&[], 0.0), None);

    // Short (< 16): linear search
    let short = make(&[-1.0, 0.0, 1.0, 2.5, 5.0]);
    assert_eq!(last_index_less_or_equal(&short, -2.0), None);
    assert_eq!(last_index_less_or_equal(&short, -1.0), Some(0));
    assert_eq!(last_index_less_or_equal(&short, -0.5), Some(0));
    assert_eq!(last_index_less_or_equal(&short, 0.0), Some(1));
    assert_eq!(last_index_less_or_equal(&short, 2.5), Some(3));
    assert_eq!(last_index_less_or_equal(&short, 3.0), Some(3));
    assert_eq!(last_index_less_or_equal(&short, 5.0), Some(4));
    assert_eq!(last_index_less_or_equal(&short, 10.0), Some(4));

    // Long (>= 16): binary search
    let thresholds: Vec<f32> = (0..32).map(|i| i as f32 * 10.0).collect();
    let long = make(&thresholds);
    assert_eq!(last_index_less_or_equal(&long, -5.0), None);
    assert_eq!(last_index_less_or_equal(&long, 0.0), Some(0));
    assert_eq!(last_index_less_or_equal(&long, 5.0), Some(0));
    assert_eq!(last_index_less_or_equal(&long, 10.0), Some(1));
    assert_eq!(last_index_less_or_equal(&long, 150.0), Some(15));
    assert_eq!(last_index_less_or_equal(&long, 155.0), Some(15));
    assert_eq!(last_index_less_or_equal(&long, 310.0), Some(31));
    assert_eq!(last_index_less_or_equal(&long, 1000.0), Some(31));

    // Short lists use upper-bound tie behavior, including signed zero.
    let duplicates = make(&[1.0, 1.0, 2.0]);
    assert_eq!(last_index_less_or_equal(&duplicates, 1.0), Some(1));

    let zeroes = make(&[-0.0, 0.0]);
    assert_eq!(last_index_less_or_equal(&zeroes, -0.0), Some(1));
    assert_eq!(last_index_less_or_equal(&zeroes, 0.0), Some(1));

    // At 16 entries, vanilla returns Arrays.binarySearch's hit, not the last tie.
    // Expected indices were checked on the JVM.
    let duplicates = make(&[
        0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 7.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0,
    ]);
    assert_eq!(last_index_less_or_equal(&duplicates, 7.0), Some(7));

    let zeroes = make(&[
        -8.0, -7.0, -6.0, -5.0, -4.0, -3.0, -2.0, -0.0, -0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0,
    ]);
    assert_eq!(last_index_less_or_equal(&zeroes, -0.0), Some(7));
    assert_eq!(last_index_less_or_equal(&zeroes, 0.0), Some(9));
}

#[test]
fn component_select_normalizes_text_components_books_and_entity_ids() {
    let mut models = ItemModels::default();
    for (item_id, definition) in [
        (
            "minecraft:bread",
            r##"{"model":{
                "type":"minecraft:select","property":"minecraft:component","component":"minecraft:custom_name",
                "cases":[
                    {"when":{"text":"","extra":[{"text":"Styled Item","strikethrough":false,"obfuscated":false,"bold":false,"italic":true,"underlined":false,"color":"gold"}]},"model":{"type":"minecraft:model","model":"example:item/styled"}},
                    {"when":{"text":"","extra":[{"text":"Hex Item","color":"#FFAA00"}]},"model":{"type":"minecraft:model","model":"example:item/hex"}}
                ],
                "fallback":{"type":"minecraft:model","model":"minecraft:item/bread"}
            }}"##,
        ),
        (
            "minecraft:written_book",
            r#"{"model":{
                "type":"minecraft:select","property":"minecraft:component","component":"minecraft:written_book_content",
                "cases":[{"when":{"generation":1,"pages":[{"raw":"Page 1"}],"resolved":true,"title":{"raw":"Ledger"},"author":"Alice"},"model":{"type":"minecraft:model","model":"example:item/ledger"}}],
                "fallback":{"type":"minecraft:model","model":"minecraft:item/written_book"}
            }}"#,
        ),
        (
            "minecraft:frog_spawn_egg",
            r#"{"model":{
                "type":"select","property":"component","component":"entity_data",
                "cases":[{"when":{"id":"frog","variant":"cold"},"model":{"type":"minecraft:model","model":"example:item/cold_variant"}}],
                "fallback":{"type":"minecraft:model","model":"minecraft:item/frog_spawn_egg"}
            }}"#,
        ),
    ] {
        models
            .definitions
            .insert(item_id.into(), ClientItem::from_json(definition).unwrap());
        Arc::make_mut(&mut models.prototypes).insert(
            item_id.into(),
            serde_json::json!({"minecraft:item_model": item_id}),
        );
    }

    let ctx = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 0,
    };
    let resolve_model = |stack: &StackView| -> String {
        let resolved = models.resolve(stack, &ctx, &NoEnv);
        let LayerContent::Model { model } = &resolved.layers[0].content else {
            panic!("expected model");
        };
        model.clone()
    };

    let mut bread = StackView::new("minecraft:bread", 1);
    bread.patch.insert(
        "minecraft:custom_name".into(),
        Some(json!(["", {"text": "Styled Item", "strikethrough": 0, "obfuscated": 0, "bold": 0, "italic": 1, "underlined": 0, "color": "gold"}])),
    );
    assert_eq!(resolve_model(&bread), "example:item/styled");

    // Vanilla's SelectItemModel hashes TextColor(value, name), so `#ffaa00` matches `#FFAA00` but not `gold`.
    let mut hex_miss = StackView::new("minecraft:bread", 1);
    hex_miss.patch.insert(
        "minecraft:custom_name".into(),
        Some(json!(["", {"text": "Styled Item", "strikethrough": false, "obfuscated": false, "bold": false, "italic": true, "underlined": false, "color": "#ffaa00"}])),
    );
    assert_eq!(resolve_model(&hex_miss), "minecraft:item/bread");

    let mut hex_hit = StackView::new("minecraft:bread", 1);
    hex_hit.patch.insert(
        "minecraft:custom_name".into(),
        Some(json!({"text": "", "extra": [{"text": "Hex Item", "color": "#ffaa00"}]})),
    );
    assert_eq!(resolve_model(&hex_hit), "example:item/hex");

    let mut book = StackView::new("minecraft:written_book", 1);
    book.patch.insert(
        "minecraft:written_book_content".into(),
        Some(json!({"title": "Ledger", "author": "Alice", "generation": 1, "pages": [{"text": "Page 1"}], "resolved": 1})),
    );
    assert_eq!(resolve_model(&book), "example:item/ledger");

    let mut egg = StackView::new("minecraft:frog_spawn_egg", 1);
    egg.patch.insert(
        "minecraft:entity_data".into(),
        Some(json!({"id": "minecraft:frog", "variant": "cold"})),
    );
    assert_eq!(resolve_model(&egg), "example:item/cold_variant");
}

#[test]
fn static_item_classification_and_resolution_match_uncached_resolve() {
    let mut models = ItemModels::default();
    let mut insert = |item: &str, model_id: &str, definition: Value, extra: Vec<(&str, Value)>| {
        models
            .definitions
            .insert(model_id.into(), ClientItem::decode(&definition).unwrap());
        let mut proto = serde_json::json!({"minecraft:item_model": model_id});
        for (k, v) in extra {
            proto[k] = v;
        }
        Arc::make_mut(&mut models.prototypes).insert(item.into(), proto);
    };

    // Static items: plain leaf, constant-tinted leaf, empty, composite with transform + oversized_in_gui.
    insert(
        "minecraft:stone",
        "minecraft:stone",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:block/stone"}}),
        vec![],
    );
    insert(
        "minecraft:tinted_gem",
        "minecraft:tinted_gem",
        json!({
            "oversized_in_gui": true,
            "model": {
                "type": "minecraft:composite",
                "transformation": [1.0, 0.0, 0.0, 0.25, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
                "models": [
                    {"type": "minecraft:model", "model": "minecraft:item/base", "tints": [{"type": "minecraft:constant", "value": -1}]},
                    {"type": "minecraft:empty"},
                    {"type": "minecraft:model", "model": "minecraft:item/overlay", "tints": [{"type": "minecraft:constant", "value": [1.0, 0.5, 0.0]}]}
                ]
            }
        }),
        vec![],
    );
    insert(
        "minecraft:empty_item",
        "minecraft:empty_item",
        json!({"model": {"type": "minecraft:empty"}}),
        vec![],
    );
    // Air must never be static even if given a definition.
    insert(
        "minecraft:air",
        "minecraft:air",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/air"}}),
        vec![],
    );
    // Prototype foil items must never be classified static.
    insert(
        "minecraft:enchanted_golden_apple",
        "minecraft:enchanted_golden_apple",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/golden_apple"}}),
        vec![("minecraft:enchantment_glint_override", json!(true))],
    );
    insert(
        "minecraft:default_enchanted",
        "minecraft:default_enchanted",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/stick"}}),
        vec![("minecraft:enchantments", json!({"minecraft:sharpness": 1}))],
    );
    insert(
        "minecraft:compass",
        "minecraft:compass",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/compass"}}),
        vec![("minecraft:lodestone_tracker", json!({"tracked": true}))],
    );

    // Dynamic tint sources must never be static.
    insert(
        "minecraft:leather_helmet",
        "minecraft:leather_helmet",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/leather_helmet", "tints": [{"type": "minecraft:dye", "default": -6265536}]}}),
        vec![],
    );
    insert(
        "minecraft:grass_block",
        "minecraft:grass_block",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:block/grass_block", "tints": [{"type": "minecraft:grass", "temperature": 0.5, "downfall": 1.0}]}}),
        vec![],
    );
    insert(
        "minecraft:potion",
        "minecraft:potion",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/potion", "tints": [{"type": "minecraft:potion", "default": -13083194}]}}),
        vec![],
    );
    insert(
        "minecraft:cmd_tinted",
        "minecraft:cmd_tinted",
        json!({"model": {"type": "minecraft:model", "model": "minecraft:item/stick", "tints": [{"type": "minecraft:custom_model_data", "default": -1}]}}),
        vec![],
    );

    // Dynamic node types: Condition (bow/using), RangeDispatch (clock/damage), Select (trimmed armor),
    // Special (shield), BundleSelectedItem, and Composite containing a dynamic child.
    insert(
        "minecraft:bow",
        "minecraft:bow",
        json!({"model": {
            "type": "minecraft:condition",
            "property": "minecraft:using_item",
            "on_true": {"type": "minecraft:model", "model": "minecraft:item/bow_pulling_0"},
            "on_false": {"type": "minecraft:model", "model": "minecraft:item/bow"}
        }}),
        vec![],
    );
    insert(
        "minecraft:clock",
        "minecraft:clock",
        json!({"model": {
            "type": "minecraft:range_dispatch",
            "property": "minecraft:time",
            "source": "daytime",
            "entries": [{"threshold": 0.0, "model": {"type": "minecraft:model", "model": "minecraft:item/clock_00"}}],
            "fallback": {"type": "minecraft:model", "model": "minecraft:item/clock_00"}
        }}),
        vec![],
    );
    insert(
        "minecraft:iron_chestplate",
        "minecraft:iron_chestplate",
        json!({"model": {
            "type": "minecraft:select",
            "property": "minecraft:trim_material",
            "cases": [{"when": "minecraft:gold", "model": {"type": "minecraft:model", "model": "minecraft:item/iron_chestplate_gold_trim"}}],
            "fallback": {"type": "minecraft:model", "model": "minecraft:item/iron_chestplate"}
        }}),
        vec![],
    );
    insert(
        "minecraft:shield",
        "minecraft:shield",
        json!({"model": {"type": "minecraft:special", "base": "minecraft:item/shield", "model": {"type": "minecraft:shield"}}}),
        vec![],
    );
    insert(
        "minecraft:bundle",
        "minecraft:bundle",
        json!({"model": {"type": "minecraft:bundle/selected_item"}}),
        vec![],
    );
    insert(
        "minecraft:composite_dynamic",
        "minecraft:composite_dynamic",
        json!({"model": {
            "type": "minecraft:composite",
            "models": [
                {"type": "minecraft:model", "model": "minecraft:item/base"},
                {"type": "minecraft:condition", "property": "minecraft:damaged",
                 "on_true": {"type": "minecraft:model", "model": "minecraft:item/damaged"},
                 "on_false": {"type": "minecraft:model", "model": "minecraft:item/ok"}}
            ]
        }}),
        vec![],
    );

    let static_ids = models.static_item_ids();
    assert_eq!(
        static_ids,
        vec![
            "minecraft:empty_item",
            "minecraft:stone",
            "minecraft:tinted_gem",
        ]
    );

    for item in [
        "minecraft:stone",
        "minecraft:tinted_gem",
        "minecraft:empty_item",
    ] {
        assert!(models.is_static_item(item), "{item} should be static");
        let cached = models.resolve_static(item).expect("static item resolves");
        for display in DisplayContext::ALL {
            for count in [1, 16, 64] {
                let ctx = Context {
                    display,
                    owner: None,
                    level: None,
                    seed: count,
                };
                let uncached = models.resolve(&StackView::new(item, count), &ctx, &NoEnv);
                assert_eq!(cached, uncached, "{item} in {display:?} count={count}");
            }
        }
    }

    for dynamic in [
        "minecraft:air",
        "minecraft:unknown_item",
        "minecraft:enchanted_golden_apple",
        "minecraft:default_enchanted",
        "minecraft:compass",
        "minecraft:leather_helmet",
        "minecraft:grass_block",
        "minecraft:potion",
        "minecraft:cmd_tinted",
        "minecraft:bow",
        "minecraft:clock",
        "minecraft:iron_chestplate",
        "minecraft:shield",
        "minecraft:bundle",
        "minecraft:composite_dynamic",
    ] {
        assert!(
            !models.is_static_item(dynamic),
            "{dynamic} must not be static"
        );
        assert!(
            models.resolve_static(dynamic).is_none(),
            "{dynamic} must return None"
        );
    }
}

#[test]
fn canonical_identifier_fast_path_matches_identifier_codec() {
    for raw in [
        "minecraft:stone",
        "example:dir/sub_item-1.2",
        "stone",
        ":stone",
        "BAD:Upper",
        "a:b:c",
        "",
        ":",
    ] {
        if is_canonical_identifier(raw) {
            assert_eq!(identifier(raw).unwrap(), raw);
        }
    }
}
