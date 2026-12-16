#![cfg(test)]
//! `DrawContext::request_cursor` through the game's generated dispatch, to the cursor the frame's
//! end puts on the window (`apply_cursor_icon`).
use horizon_client::hud::HudBatch;
use horizon_client::text::{Style, Text};
use horizon_client::widgets::{Cursor, take_cursor};
use mod_api::{ComponentHoverEvent, CursorShape, Hooks, ModEntry};
use mod_platform::testing::with_mods;
use std::sync::Mutex;

const SHAPES: [(CursorShape, Cursor); 8] = [
    (CursorShape::Arrow, Cursor::Arrow),
    (CursorShape::Ibeam, Cursor::Ibeam),
    (CursorShape::Crosshair, Cursor::Crosshair),
    (CursorShape::PointingHand, Cursor::PointingHand),
    (CursorShape::ResizeNs, Cursor::ResizeNs),
    (CursorShape::ResizeEw, Cursor::ResizeEw),
    (CursorShape::ResizeAll, Cursor::ResizeAll),
    (CursorShape::NotAllowed, Cursor::NotAllowed),
];

/// What the next draw asks for, in order.
static ASKS: Mutex<Vec<CursorShape>> = Mutex::new(Vec::new());

struct Asks;
#[mod_api::__subscriptions]
impl Hooks for Asks {
    fn component_hover(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut ComponentHoverEvent<'_>,
    ) -> mod_api::Flow {
        for shape in ASKS.lock().unwrap().iter() {
            event.draw.request_cursor(*shape);
        }
        mod_api::Flow::Cancel
    }
}

#[test]
#[ignore = "daily"]
fn a_mods_last_cursor_request_shows_for_that_frame_only() {
    let text = Text::from(serde_json::json!({
        "text": "x", "hover_event": { "action": "show_text", "value": "hi" }
    }));
    let style: Style = text.spans[0].style.clone();
    let mods: mod_api::Mods = vec![ModEntry::new("asks", Box::new(Asks))].into();
    let mut batch = HudBatch::scratch([320, 240]);
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let _ = take_cursor();
            game.keyboard_mouse = true;
            game.settings.allow_cursor_changes = true;
            let mut frame = |game: &mut crate::game::Game<'_>, asks: &[CursorShape]| {
                *ASKS.lock().unwrap() = asks.to_vec();
                game.component_hover_effect(&mut batch, &style, (40.0, 30.0));
                game.apply_cursor_icon();
                game.cursor_icon
            };
            for (shape, cursor) in SHAPES {
                assert_eq!(frame(game, &[shape]), cursor, "{shape:?}");
            }
            // The frame's last request wins.
            assert_eq!(
                frame(game, &[CursorShape::Ibeam, CursorShape::PointingHand]),
                Cursor::PointingHand
            );
            // A frame that asks for nothing is back to the arrow.
            assert_eq!(frame(game, &[]), Cursor::Arrow);
            // The player's "Allow Cursor Changes" option turns every request off.
            game.settings.allow_cursor_changes = false;
            assert_eq!(frame(game, &[CursorShape::Crosshair]), Cursor::Arrow);
        });
    });
}
