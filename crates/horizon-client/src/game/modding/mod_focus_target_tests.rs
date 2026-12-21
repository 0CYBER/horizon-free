#![cfg(test)]
//! `DrawContext::focus_target` and `scroll_area` through the game's generated dispatch, to the
//! focus targets and lists the frame leaves for a controller (`widgets::last_targets`,
//! `last_scroll_areas`).
use horizon_client::gamepad::ScrollArea;
use horizon_client::hud::HudBatch;
use horizon_client::text::{Style, Text};
use horizon_client::widgets::{self, Kind, Target};
use mod_api::{ComponentHoverEvent, FocusKind, Hooks, ModEntry};
use mod_platform::testing::with_mods;
use std::sync::Mutex;

/// What each registration answered, in order.
static ANSWERS: Mutex<Vec<bool>> = Mutex::new(Vec::new());

/// A settings page and a quest list drawn by hand: a translated slider, a tab, two rows of a
/// clipped list (one scrolled out of view), the list itself, and calls that register nothing.
struct Page;
#[mod_api::__subscriptions]
impl Hooks for Page {
    fn component_hover(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut ComponentHoverEvent<'_>,
    ) -> mod_api::Flow {
        let draw = &mut *event.draw;
        let mut answers = Vec::new();
        assert!(draw.push_translation());
        assert!(draw.translate([5.0, 7.0]));
        answers.push(draw.focus_target(
            [10.0, 10.0, 100.0, 20.0],
            FocusKind::Slider {
                value: 1.5,
                track: [14.0, 92.0],
            },
        ));
        assert!(draw.pop_translation());
        let tab = FocusKind::Tab { selected: true };
        answers.push(draw.focus_target([200.0, 0.0, 30.0, 20.0], tab));
        draw.push_clip([0.0, 100.0, 100.0, 40.0]).unwrap();
        for y in [110.0, 150.0] {
            let rect = [0.0, y, 100.0, 20.0];
            draw.widget_button(rect, &mod_api::Text::literal("row"), true, false)
                .unwrap();
            answers.push(draw.focus_target(rect, FocusKind::Row));
        }
        assert!(!draw.scroll_area([0.0, 160.0, 100.0, 40.0], 1.0, 20.0));
        draw.pop_clip().unwrap();
        answers.push(draw.focus_target([0.0, 0.0, 0.0, 20.0], FocusKind::Row));
        answers.push(draw.scroll_area([0.0, 100.0, 100.0, 40.0], 50.0, 30.0));
        answers.push(draw.scroll_area([0.0, 100.0, 100.0, 40.0], 0.0, 0.0));
        let frame = widgets::take();
        let area = [0.0, 0.0, 100.0, 20.0];
        for _ in 0..1024 {
            assert!(draw.focus_target(area, FocusKind::Row));
            assert!(draw.scroll_area(area, 0.0, 30.0));
        }
        assert!(!draw.focus_target(area, FocusKind::Row));
        assert!(!draw.scroll_area(area, 0.0, 30.0));
        widgets::put(frame);
        *ANSWERS.lock().unwrap() = answers;
        mod_api::Flow::Cancel
    }
}

#[test]
#[ignore = "daily"]
fn a_mods_targets_and_lists_reach_the_controllers_focus() {
    let text = Text::from(serde_json::json!({
        "text": "x", "hover_event": { "action": "show_text", "value": "hi" }
    }));
    let style: Style = text.spans[0].style.clone();
    let mods: mod_api::Mods = vec![ModEntry::new("page", Box::new(Page))].into();
    let mut batch = HudBatch::scratch([320, 240]);
    with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            drop(widgets::take());
            game.component_hover_effect(&mut batch, &style, (40.0, 30.0));
            widgets::end_frame(1);
            let targets = crate::game::key_focus::drawn_targets();
            assert_eq!(targets.len(), 3, "hidden buttons must stay out of focus");
            assert!(
                targets
                    .iter()
                    .any(|t| t.rect == [0.0, 110.0, 100.0, 20.0] && t.kind == Kind::Row)
            );
        });
    });
    assert_eq!(
        *ANSWERS.lock().unwrap(),
        [true, true, true, false, false, true, false]
    );
    assert_eq!(
        widgets::last_targets(),
        [
            Target {
                rect: [15.0, 17.0, 100.0, 20.0],
                kind: Kind::Slider {
                    value: 1.0,
                    track: [19.0, 92.0],
                },
            },
            Target {
                rect: [200.0, 0.0, 30.0, 20.0],
                kind: Kind::Tab(true),
            },
            Target {
                rect: [0.0, 110.0, 100.0, 20.0],
                kind: Kind::Row,
            },
        ]
    );
    assert_eq!(
        widgets::last_scroll_areas(),
        [ScrollArea {
            rect: [0.0, 100.0, 100.0, 40.0],
            amount: 30.0,
            up: true,
            down: false,
        }]
    );
}
