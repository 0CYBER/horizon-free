use super::*;
use mod_api::text::TextForm;
use serde_json::json;

#[test]
fn default_stack_builders_build_cross_clone_and_drop_512_deep_text() {
    // Integrated and network workers use named builders without stack_size;
    // exercise that default as well as std::thread::spawn's unnamed default.
    for name in [None, Some("Server thread"), Some("horizon-net")] {
        let builder = std::thread::Builder::new();
        let builder = match name {
            Some(name) => builder.name(name.into()),
            None => builder,
        };
        builder
            .spawn(|| {
                let mut text = mod_api::Text::literal("leaf");
                for _ in 1..512 {
                    let mut parent = mod_api::Text::literal("parent");
                    parent.children.push(text);
                    text = parent;
                }
                let engine = text.try_into_engine(&()).unwrap();
                let restored = engine.try_into_api().unwrap();
                assert_eq!(TextForm::try_from(&restored).unwrap().nodes.len(), 512);
                drop((text.clone(), restored.clone(), engine.clone()));
                drop((text, restored, engine));
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn recursive_fields_survive_512_nodes_on_256_kib() {
    std::thread::Builder::new().stack_size(256 * 1024).spawn(|| {
        for (relation, depth) in (0..9).flat_map(|r| [(r, 512), (r, 513)]) {
            let mut source = json!({"text":"leaf", "bold":false, "test:metadata":17});
            for _ in 1..depth {
                let mut parent = match relation {
                    0 => json!({"text":"parent"}),
                    1 => json!({"translate":"test:translation", "fallback":"%s"}),
                    2 => json!({"selector":"@s"}),
                    3 => json!({"object":"atlas", "sprite":"test:icon"}),
                    6 => json!({"nbt":"name", "storage":"test:data", "interpret":true}),
                    7 => json!({"object":"player", "player":{"name":"test"}}),
                    8 => json!({"text":""}),
                    _ => json!({"text":"parent"}),
                };
                let fields = parent.as_object_mut().unwrap();
                match relation {
                    0 | 1 => { fields.insert(if relation == 0 { "extra" } else { "with" }.into(), serde_json::Value::Array(vec![source])); }
                    2 | 3 | 6 | 7 => { fields.insert(if relation == 2 || relation == 6 { "separator" } else { "fallback" }.into(), source); }
                    _ => {
                        let mut hover = if relation == 4 { json!({"action":"show_text"}) } else { json!({"action":"show_entity", "id":"minecraft:pig", "uuid":[0,0,0,1]}) };
                        hover.as_object_mut().unwrap().insert(if relation == 4 { "value" } else { "name" }.into(), source);
                        fields.insert("hover_event".into(), hover);
                    }
                }
                source = parent;
            }
            let engine = horizon_client_core::text::Text::empty().with_component(source);
            if depth == 513 {
                assert!(matches!(engine.try_into_api(), Err(mod_api::text::TextFormError::TooDeep)));
                assert!(matches!(captured_text(&engine.component_view()), Err(mod_api::text::TextFormError::TooDeep)));
                std::mem::forget(engine);
                continue;
            }
            let api = engine.try_into_api().unwrap();
            let expected = TextForm::try_from(&api).unwrap();
            assert_eq!(expected.nodes.len(), 512);
            assert!(matches!(&expected.nodes.last().unwrap().content, mod_api::text::TextNodeContent::Literal(s) if s == "leaf"));
            let emitted = api.try_into_engine(&()).unwrap();
            let restored = emitted.try_into_api().unwrap();
            let actual = TextForm::try_from(&restored).unwrap();
            assert_eq!(actual, expected);
            // Recursive ownership operations are not the crossing guarantee.
            std::mem::forget((engine, api, emitted, restored));
        }
    }).unwrap().join().unwrap();
}

#[test]
fn too_deep_is_refused_before_cloning_opaque_metadata() {
    // Keep opaque metadata much deeper than the small stack could recursively clone.
    // The component-depth refusal must win before any metadata is copied.
    let mut opaque = Tag::Byte(1);
    for _ in 0..4096 {
        opaque = Tag::List(vec![opaque]);
    }
    let mut api = mod_api::Text::literal("leaf");
    for _ in 1..513 {
        api = mod_api::Text::literal("parent").append(api);
    }
    // Build the source separately without serde's recursive json! value serializer.
    let mut component = json!({"text":"leaf"});
    for _ in 1..513 {
        let mut parent = serde_json::Map::new();
        parent.insert("text".into(), "parent".into());
        parent.insert("extra".into(), serde_json::Value::Array(vec![component]));
        component = serde_json::Value::Object(parent);
    }
    api.metadata = Tag::compound([("test:opaque", opaque)]);
    // A separate opaque value avoids cloning either deep input in the test itself.
    let mut opaque = serde_json::Value::Null;
    for _ in 0..4096 {
        opaque = serde_json::Value::Array(vec![opaque]);
    }
    component
        .as_object_mut()
        .unwrap()
        .insert("test:opaque".into(), opaque);
    let engine = horizon_client_core::text::Text::empty().with_component(component);
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            assert!(matches!(
                api.try_into_engine(&()),
                Err(mod_api::text::TextFormError::TooDeep)
            ));
            assert!(matches!(
                engine.try_into_api(),
                Err(mod_api::text::TextFormError::TooDeep)
            ));
            std::mem::forget((api, engine));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn span_only_hover_sources_are_validated_and_materialized_iteratively() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            use horizon_client_core::text::{Span, Style, Text as Engine};
            for depth in [512, 513] {
                let mut text = Engine::from_spans(vec![Span::new("leaf", Style::default())]);
                for _ in 1..depth {
                    text = Engine::from_spans(vec![Span::new(
                        "parent",
                        Style {
                            hover: Some(std::sync::Arc::new(text)),
                            ..Style::default()
                        },
                    )]);
                }
                let api = text.try_into_api();
                if depth == 513 {
                    assert!(matches!(api, Err(mod_api::text::TextFormError::TooDeep)));
                } else {
                    assert_eq!(
                        TextForm::try_from(api.as_ref().unwrap())
                            .unwrap()
                            .nodes
                            .len(),
                        512
                    );
                }
                std::mem::forget((text, api));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn array_root_and_children_keep_order_and_metadata() {
    let source = json!([
        {"text":"root", "extra":[{"text":"first"}], "bold":false},
        {"text":"second", "test:metadata":{"id":7}}
    ]);
    let api = captured_text(&source).unwrap();
    assert_eq!(api.children.len(), 2);
    assert_eq!(
        owned_text_component(&api).unwrap(),
        json!({
            "text":"root", "bold":false,
            "extra":[{"text":"first"}, {"text":"second", "test:metadata":{"id":7}}]
        })
    );
}

#[test]
fn component_view_borrows_retained_source() {
    let engine = horizon_client_core::text::Text::empty().with_component(json!({"text":"source"}));
    assert!(matches!(
        engine.component_view(),
        std::borrow::Cow::Borrowed(_)
    ));
}
