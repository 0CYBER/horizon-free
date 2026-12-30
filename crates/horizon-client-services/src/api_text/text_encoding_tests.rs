fn test_profile(signed: bool) -> mod_api::text::TextProfile {
    let mut profile = mod_api::text::TextProfile::default();
    profile.name = Some("Test".into());
    if signed {
        let mut p = mod_api::text::TextProfileProperty::default();
        p.name = "textures".into();
        p.value = "data".into();
        p.signature = Some("signed".into());
        profile.properties.push(p);
    }
    profile
}
use super::TryIntoEngine;
use mod_api::text::{Text, TextClick, TextContent as C, TextHover, TextNbtSource, TextObject};
use serde_json::json;

#[test]
fn owned_text_keeps_unresolved_translation_style_and_ordered_children() {
    let mut text = Text::translate("test.message", vec![Text::literal("7")]);
    text.style.bold = Some(false);
    text.style.color = Some("red".into());
    text.style.shadow_color = Some(0xff001122);
    text.style.click = Some(TextClick::RunCommand("/test".into()));
    text.style.metadata = mod_api::Tag::compound([(
        "click_event",
        mod_api::Tag::compound([("test:extra", mod_api::Tag::Byte(1))]),
    )]);
    text.metadata = mod_api::Tag::compound([(
        "test:context",
        mod_api::Tag::compound([("value", mod_api::Tag::Int(7))]),
    )]);
    text.children.push(Text::literal("first"));
    text.children.push(Text::literal("second"));
    let engine: Result<horizon_client_core::text::Text, mod_api::text::TextFormError> =
        text.try_into_engine(&());
    assert_eq!(
        engine.unwrap().component(),
        json!({
            "translate":"test.message", "with":[7], "bold":false, "color":"red",
            "shadow_color":-16772830, "click_event":{"action":"run_command", "command":"/test", "test:extra":1},
            "test:context":{"value":7}, "extra":[{"text":"first"}, {"text":"second"}]
        })
    );
}

#[test]
fn owned_text_retains_dynamic_sources_and_inline_profile_properties() {
    for (content, expected) in [
        (C::Keybind("key.jump".into()), json!({"keybind":"key.jump"})),
        (
            C::Selector {
                pattern: "@p".into(),
                separator: Some(Box::new(Text::literal(","))),
            },
            json!({"selector":"@p", "separator":{"text":","}}),
        ),
        (
            C::Score {
                name: "@s".into(),
                objective: "test".into(),
            },
            json!({"score":{"name":"@s", "objective":"test"}}),
        ),
        (
            C::Nbt {
                path: "value".into(),
                interpret: true,
                source: TextNbtSource::Storage("test:data".into()),
                separator: None,
            },
            json!({"nbt":"value", "interpret":true, "storage":"test:data"}),
        ),
        (
            C::Object(TextObject::Player {
                profile: test_profile(true),
                hat: false,
                fallback: Some(Box::new(Text::literal("head"))),
            }),
            json!({"object":"player", "player":{"name":"Test", "properties":[{"name":"textures", "value":"data", "signature":"signed"}]}, "hat":false, "fallback":{"text":"head"}}),
        ),
    ] {
        let engine = Text::new(content).try_into_engine(&()).unwrap();
        assert_eq!(engine.component(), expected);
    }
}

#[test]
fn object_fallback_encoder_keeps_default_styling_and_translation_tree() {
    let mut styled = Text::literal("styled");
    styled.style.italic = Some(false);
    for player in [true, false] {
        for (fallback, expected) in [
            (None, None),
            (
                Some(Box::new(styled.clone())),
                Some(json!({"text":"styled", "italic":false})),
            ),
            (
                Some(Box::new(Text::translate("test.head", vec![]))),
                Some(json!({"translate":"test.head"})),
            ),
        ] {
            let object = if player {
                TextObject::Player {
                    profile: test_profile(false),
                    hat: true,
                    fallback,
                }
            } else {
                TextObject::Atlas {
                    atlas: "minecraft:blocks".into(),
                    sprite: "test:icon".into(),
                    fallback,
                }
            };
            let engine = Text::new(C::Object(object)).try_into_engine(&()).unwrap();
            match expected {
                None => {
                    assert!(engine.component().get("fallback").is_none());
                    assert_eq!(
                        engine.plain(),
                        if player { "[Test head]" } else { "[test:icon]" }
                    );
                }
                Some(expected) => assert_eq!(engine.component()["fallback"], expected),
            }
        }
    }
}

#[test]
fn raw_file_action_metadata_does_not_reach_the_engine() {
    let mut text = Text::literal("remote");
    for metadata in [&mut text.metadata, &mut text.style.metadata] {
        for field in ["click_event", "clickEvent"] {
            let mod_api::Tag::Compound(fields) = metadata else {
                unreachable!()
            };
            fields.insert(
                field.into(),
                mod_api::Tag::compound([
                    ("action", mod_api::Tag::String("open_file".into())),
                    ("path", mod_api::Tag::String("test-file".into())),
                ]),
            );
        }
    }
    let engine = text.try_into_engine(&()).unwrap();
    assert!(engine.spans.iter().all(|span| span.style.click.is_none()));
    assert!(engine.component().get("click_event").is_none());
    assert!(engine.component().get("clickEvent").is_none());
}

#[test]
fn owned_text_keeps_hover_uuid_name_and_component_removal_patch() {
    let mut text = Text::literal("entity");
    text.style.hover = Some(TextHover::Entity {
        kind: "minecraft:pig".into(),
        id: [0x1122334455667788, 0x99aabbccddeeff00],
        name: Some(Box::new(Text::literal("name"))),
    });
    let engine = text.try_into_engine(&()).unwrap();
    assert_eq!(
        engine.component()["hover_event"],
        json!({"action":"show_entity", "id":"minecraft:pig", "uuid":[287454020,1432778632,-1716864052_i64,-571539712], "name":{"text":"name"}})
    );
    text.style.hover = Some(TextHover::Item {
        id: "minecraft:stone".into(),
        count: 3,
        components: Some(mod_api::Tag::compound([(
            "!minecraft:custom_name",
            mod_api::Tag::Compound(Default::default()),
        )])),
    });
    let engine = text.try_into_engine(&()).unwrap();
    assert_eq!(
        engine.component()["hover_event"],
        json!({"action":"show_item", "id":"minecraft:stone", "count":3, "components":{"!minecraft:custom_name":{}}})
    );
}
