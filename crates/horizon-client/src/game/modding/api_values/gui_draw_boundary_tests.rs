use super::{TryIntoApi, TryIntoEngine};
use horizon_client::{
    hud_layout::{Blend, GuiDraw as D, PoseOp},
    text::Text,
};
use serde_json::json;

#[test]
fn gui_commands_keep_every_variant_field_order_and_text_source() {
    let text = Text::from(
        json!({"translate":"test.hud", "fallback":"%s", "with":[{"text":"name"}], "bold":false, "test:meta":{"n":1}}),
    );
    let commands = vec![
        D::Sprite {
            sprite: String::from("test:sprite").into(),
            x: -1,
            y: 2,
            w: 3,
            h: 4,
            region: Some([5, 6, 7, 8]),
            color: 0x12345678,
            blend: Blend::Crosshair,
        },
        D::AtlasSprite {
            sprite: "test:atlas".into(),
            x: 11,
            y: 12,
            w: 13,
            h: 14,
            color: 15,
        },
        D::Blit {
            texture: "test:texture".into(),
            blend: Blend::Nausea,
            x: 21,
            y: 22,
            w: 23,
            h: 24,
            uv: [0.25, 0.5],
            src: [26, 27],
            tex: [28, 29],
            color: 30,
        },
        D::Fill {
            x0: -31,
            y0: 32,
            x1: 33,
            y1: 34,
            color: 35,
        },
        D::FillGradient {
            x0: 36,
            y0: -37,
            x1: 38,
            y1: 39,
            top: 0x8000_0040,
            bottom: 0xFF00_0041,
        },
        D::Text {
            text: text.clone(),
            x: 41,
            y: 42,
            color: 43,
            shadow: false,
        },
        D::Item {
            slot: 40,
            x: 51,
            y: 52,
            seed: -53,
            scale: [0.5, 1.5],
            pivot: [55., 56.],
        },
        D::Push(vec![PoseOp::Translate(61., 62.), PoseOp::Scale(0.5, 1.5)]),
        D::Pop,
        D::Texture {
            id: mod_api::Identifier::parse("test:textures/gui/panel.png").unwrap(),
            x: 71,
            y: -72,
            w: 73,
            h: 74,
            uv: [1.5, 2.5],
            src: [75, -76],
            tex: [128, 64],
            color: 0xAABBCCDD,
        },
        D::PlayerFace {
            uuid: 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
            x: 71,
            y: -72,
            size: 16,
            hat: true,
            flip: true,
            color: 0x80FF_CCAA,
        },
        D::Triangles(vec![[
            horizon_client::hud_layout::GuiVertex {
                pos: [1.0, 2.0],
                argb: 0xFFFF_0000,
            },
            horizon_client::hud_layout::GuiVertex {
                pos: [3.0, 4.0],
                argb: 0x8000_FF00,
            },
            horizon_client::hud_layout::GuiVertex {
                pos: [5.0, 6.0],
                argb: 0x4000_00FF,
            },
        ]]),
    ];
    let api = commands.try_into_api().unwrap();
    let actual: Result<Vec<D>, mod_api::text::TextFormError> = api.try_into_engine(&());
    let actual = actual.unwrap();
    assert_eq!(actual, commands);
    let D::Text { text: actual, .. } = &actual[5] else {
        panic!("text command")
    };
    assert_eq!(actual.component(), text.component());
}

#[test]
fn tooltip_pairs_round_trip_without_an_item_registry() {
    let lines = vec![(horizon_client::text::Text::literal("tip"), 0xff00ff00)];
    let snapshot: Result<Vec<(mod_api::Text, u32)>, mod_api::text::TextFormError> =
        lines.try_into_api();
    let snapshot = snapshot.unwrap();
    assert_eq!(snapshot[0], (mod_api::Text::literal("tip"), 0xff00ff00));
    let restored: Result<Vec<(horizon_client::text::Text, u32)>, mod_api::text::TextFormError> =
        snapshot.try_into_engine(&());
    let restored = restored.unwrap();
    assert_eq!(restored[0].0.component(), lines[0].0.component());
    assert_eq!(restored[0].0.spans, lines[0].0.spans);
    assert_eq!(restored[0].1, lines[0].1);
}

#[test]
fn nested_text_containers_need_no_item_registry_or_stack_error() {
    let pair = (
        mod_api::text::Text::literal("a"),
        mod_api::text::Text::literal("b"),
    );
    let values = Some(vec![[pair.clone(), pair]]);
    let reference = &values;
    let actual: Result<_, mod_api::text::TextFormError> = reference.try_into_engine(&());
    let actual = actual.unwrap().unwrap();
    assert_eq!(actual[0][1].0.plain(), "a");
    assert_eq!(actual[0][1].1.plain(), "b");
}
