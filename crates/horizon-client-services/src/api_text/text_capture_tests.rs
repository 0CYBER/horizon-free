use super::{TryIntoApi, TryIntoEngine};

#[test]
fn missing_translation_template_survives_typed_iterative_boundary() {
    let language = horizon_client_core::lang::Language::of(
        "en_us",
        [("Hi %s".into(), "Wrong translation".into())],
    );
    horizon_client_core::lang::scoped(language, || {
        let engine = horizon_client_core::text::Text::translate_with_fallback(
            "test.missing",
            "Hi %s",
            &[horizon_client_core::text::Text::literal("Steve")],
        );
        let api = engine.try_into_api().unwrap();
        assert!(
            matches!(&api.content, mod_api::text::TextContent::Translatable { fallback: Some(template), .. } if template == "Hi %s")
        );
        assert_eq!(api.try_into_engine(&()).unwrap().plain(), "Hi Steve");
    });
}

#[test]
fn native_translation_fallback_survives_noop_owned_round_trip() {
    let language = horizon_client_core::lang::Language::of(
        "en_us",
        [("test.fallback".into(), "Wrong translation".into())],
    );
    horizon_client_core::lang::scoped(language, || {
        let native = horizon_client_core::text::Text::translate_with_fallback(
            "test.missing",
            "test.fallback",
            &[],
        );
        let mut api = native.try_into_api().unwrap();
        let listener = |_: &mut mod_api::text::Text| {};
        listener(&mut api);
        let actual = api.try_into_engine(&()).unwrap();
        assert_eq!(actual.plain(), "test.fallback");
        assert_eq!(actual.spans, native.spans);
        assert_eq!(actual.component(), native.component());
    });
}
use horizon_client_core::text::Text as EngineText;
use mod_api::text::{TextContent as C, TextHover};
use serde_json::json;

#[test]
fn item_and_entity_hovers_survive_a_round_trip() {
    for hover in [
        json!({"action":"show_item", "id":"minecraft:stick", "count":3, "components":{"minecraft:rarity":"epic"}}),
        json!({"action":"show_entity", "id":"minecraft:pig", "uuid":[0,1,0,2], "name":{"translate":"test.name"}}),
    ] {
        let source = json!({"text":"x", "hover_event":hover});
        let api = EngineText::from(source).try_into_api().unwrap();
        let engine = api.try_into_engine(&()).unwrap();
        assert_eq!(engine.component()["hover_event"], hover);
    }
}

#[test]
fn a_span_style_hover_matches_the_component_capture() {
    for hover in [
        json!({"action":"show_text", "value":{"text":"hi", "bold":true}}),
        json!({"action":"show_item", "id":"minecraft:stick", "count":3, "components":{"minecraft:rarity":"epic"}}),
        json!({"action":"show_entity", "id":"minecraft:pig", "uuid":[0,1,0,2], "name":"Babe"}),
        json!({"action":"show_entity", "id":"minecraft:pig", "uuid":"11223344-5566-7788-99aa-bbccddeeff00"}),
    ] {
        let source = json!({"text":"x", "hover_event":hover});
        let engine = EngineText::from(source);
        let expected = engine.try_into_api().unwrap().style.hover;
        assert!(expected.is_some());
        assert_eq!(super::style_hover(&engine.spans[0].style), expected);
    }
    let plain = EngineText::from(json!({"text":"x"}));
    assert_eq!(super::style_hover(&plain.spans[0].style), None);
}

#[test]
fn untrusted_file_action_cannot_become_local_after_a_noop_value_round_trip() {
    let source = json!({"text":"server", "click_event":{"action":"open_file", "path":"test-file"},
        "extra":[{"text":"child", "clickEvent":{"action":"open_file", "value":"test-file"}}]});
    let mut api = EngineText::from(source).try_into_api().unwrap();
    assert!(api.style.click.is_none());
    assert!(api.metadata.get("click_event").is_none());
    assert!(api.style.metadata.get("click_event").is_none());
    assert!(api.children[0].style.click.is_none());
    let listener = |_: &mut mod_api::text::Text| {};
    listener(&mut api);
    let engine = api.try_into_engine(&()).unwrap();
    assert!(engine.spans.iter().all(|span| span.style.click.is_none()));
    let component = engine.component();
    assert!(component.get("click_event").is_none());
    assert!(component["extra"][0].get("clickEvent").is_none());
}

#[test]
fn component_tree_capture_keeps_dynamic_contents_and_unknown_metadata() {
    let source = json!({"translate":"test.message", "fallback":"%s", "with":[{"text":"name", "color":"red"}],
        "bold":false, "test:meta":{"n":7}, "click_event":{"action":"custom", "id":"test:open", "payload":{"n":9}, "test:trace":1},
        "extra":[{"nbt":"value", "storage":"test:data", "interpret":true, "separator":{"text":","}},
            {"score":{"name":"@s", "objective":"test", "test:trace":2}}]});
    let api = EngineText::from(source.clone()).try_into_api().unwrap();
    assert!(
        matches!(&api.content, C::Translatable { key, fallback:Some(fallback), arguments } if key == "test.message" && fallback == "%s" && arguments.len() == 1)
    );
    assert_eq!(api.style.bold, Some(false));
    assert!(
        matches!(&api.children[0].content, C::Nbt { path, interpret:true, .. } if path == "value")
    );
    assert_eq!(
        api.style.metadata.get("click_event"),
        Some(&mod_api::Tag::compound([(
            "test:trace",
            mod_api::Tag::Byte(1)
        )]))
    );
    assert_eq!(api.try_into_engine(&()).unwrap().component(), source);
}

#[test]
fn object_fallback_round_trip_keeps_omitted_styled_and_translatable() {
    for object in [
        json!({"object":"player", "player":{"name":"Test", "properties":[{"name":"textures", "value":"data", "signature":"signed"}]}, "hat":true}),
        json!({"object":"atlas", "atlas":"minecraft:blocks", "sprite":"test:icon"}),
    ] {
        for fallback in [
            None,
            Some(json!({"text":"label", "italic":false, "extra":[{"text":"child", "bold":true}]})),
            Some(json!({"translate":"test.head", "with":[{"text":"name"}]})),
        ] {
            let mut source = object.clone();
            if let Some(fallback) = fallback {
                source["fallback"] = fallback;
            }
            let api = EngineText::from(source.clone()).try_into_api().unwrap();
            assert_eq!(api.try_into_engine(&()).unwrap().component(), source);
        }
    }
}

#[test]
fn hover_uuid_forms_keep_identity_and_unresolved_name() {
    for uuid in [
        json!("11223344-5566-7788-99aa-bbccddeeff00"),
        json!([287454020, 1432778632, -1716864052_i64, -571539712]),
    ] {
        let source = json!({"text":"entity", "hover_event":{"action":"show_entity", "id":"minecraft:pig", "uuid":uuid, "name":{"translate":"test.name"}, "test:trace":true}});
        let api = EngineText::from(source).try_into_api().unwrap();
        let Some(TextHover::Entity {
            id,
            name: Some(name),
            ..
        }) = &api.style.hover
        else {
            panic!("entity hover")
        };
        assert_eq!(*id, [0x1122334455667788, 0x99aabbccddeeff00]);
        assert!(matches!(&name.content, C::Translatable { key, .. } if key == "test.name"));
        assert_eq!(
            api.try_into_engine(&()).unwrap().component()["hover_event"],
            json!({"action":"show_entity", "id":"minecraft:pig", "uuid":[287454020,1432778632,-1716864052_i64,-571539712], "name":{"translate":"test.name"}, "test:trace":1})
        );
    }
}

#[test]
fn style_capture_reuses_snbt_flags_and_rgba_shadow_rules() {
    let source = json!({"text":"styled", "bold":0, "italic":1, "shadow_color":[1,0,0.5,1]});
    let api = EngineText::from(source).try_into_api().unwrap();
    assert_eq!(api.style.bold, Some(false));
    assert_eq!(api.style.italic, Some(true));
    assert_eq!(api.style.shadow_color, Some(0xffff007f));
}
