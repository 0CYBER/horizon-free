use super::*;
use crate::game::{Screen, native_entity_refs::tests::with_client_game};
use horizon_client::{
    component,
    hud::Rect,
    widgets::{self, Cursor},
};

/// `GuiGraphicsExtractor.RenderingTextCollector.accept`: plain glyphs or
/// empty padding lines drawn over a hoverable/clickable custom bitmap strip
/// must not clear its tooltip or pointing-hand cursor.
#[test]
#[ignore = "daily"]
fn a_dialog_keeps_hover_tooltip_and_hand_cursor_under_overlaid_plain_text() {
    with_client_game(|game| {
        let root =
            std::env::temp_dir().join(format!("horizon-dialog-draw-hover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 16, 9);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&vec![255; 16 * 9 * 4])
                .unwrap();
        }
        let font_json = br#"{
                "providers": [
                    {"type":"bitmap","file":"custom:font/row.png","height":9,"ascent":8,"chars":["a"]},
                    {"type":"space","advances":{"\uE001":-17.0,"\uE002":17.0}}
                ]
            }"#;
        for (path, bytes) in [
            ("assets/custom/font/strip.json", font_json.as_slice()),
            ("assets/custom/textures/font/row.png", png_bytes.as_slice()),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let prev_font = std::mem::replace(
            &mut game.gui.atlas.font,
            Font::load(
                &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
                &std::collections::HashMap::new(),
                &[],
                (4096, 1024),
                (512, 512),
                Rect {
                    u0: 0.0,
                    v0: 0.0,
                    u1: 0.0,
                    v1: 0.0,
                    w: 1,
                    h: 1,
                },
            ),
        );
        let _ = std::fs::remove_dir_all(&root);

        let line = component::to_text(
            &serde_json::json!([
                "",
                {
                    "text": "a\u{E001}",
                    "font": "custom:strip",
                    "shadow_color": 0,
                    "click_event": {"action": "custom", "id": "test:row"},
                    "hover_event": {"action": "show_text", "value": "Row tooltip"}
                },
                {"text": "a", "font": "custom:strip", "shadow_color": 0}
            ]),
            &mut |_| Text::empty(),
        );
        assert_eq!(line.spans.last().unwrap().style.hover, None);
        assert_eq!(line.spans.last().unwrap().style.click, None);
        let s = |value: &str| Tag::String(value.into());
        let tag = Tag::compound([("type", s("notice")), ("title", s("Hi"))]);
        let mut dialog = Dialog::parse(&tag).unwrap();
        dialog.body = vec![Body::Message {
            contents: line,
            width: 100,
        }];
        game.title = None;
        game.screen = Screen::Playing;
        game.dialogs.open = Some(Open {
            dialog,
            values: Vec::new(),
            fields: Vec::new(),
            focus: None,
            scroll: ui::Scroll::default(),
            dragging: None,
            selecting: None,
            layout: LayoutCache::default(),
        });

        // Locate the placed body line so the cursor hits the overlaid plain text
        // in the middle of the strip (y + 4), not only the 1px top band (y - 1..y).
        let layout = game.dialog_layout().unwrap();
        let (line_x, line_y) = layout
            .placed(0.0)
            .find_map(|(part, _)| match part {
                Part::Line(_, x, y) => Some((x, y)),
                _ => None,
            })
            .expect("dialog body has a text line");

        game.cursor = (0.0, 0.0).into();
        let _ = widgets::take_cursor();
        let baseline = game.hud([640, 480]).vertices.len();
        assert_eq!(widgets::take_cursor(), Cursor::Arrow);

        game.cursor = (line_x + 8.0, line_y + 4.0).into();
        let hovered_verts = game.hud([640, 480]).vertices.len();
        let cursor_after = widgets::take_cursor();

        game.close_dialogs();
        game.gui.atlas.font = prev_font;

        assert_eq!(
            cursor_after,
            Cursor::PointingHand,
            "overlaid plain text must not clear the underlying strip's hand cursor"
        );
        assert!(
            hovered_verts > baseline,
            "overlaid plain text must not suppress the underlying strip's hover tooltip \
                 (hovered_verts={hovered_verts}, baseline={baseline})"
        );
    });
}
