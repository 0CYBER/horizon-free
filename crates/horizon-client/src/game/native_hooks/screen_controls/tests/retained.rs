use super::*;
use horizon_client::widgets;
use mod_api::client::widgets::{Checkbox, ScrollPanel, SelectionList, Widgets};
use mod_api::{
    ControlPresentation, ScreenControl, ScreenControlsEvent, ScreenRenderPostEvent, Text,
};

#[derive(Clone)]
struct Page {
    groups: Arc<Mutex<Vec<Widgets>>>,
    controls: Arc<Mutex<Vec<ScreenControl>>>,
}

#[mod_api::__subscriptions]
impl Hooks for Page {
    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        for group in self.groups.lock().unwrap().iter_mut() {
            group.draw(event.draw, host, event.screen.mouse).unwrap();
        }
    }

    fn screen_controls(&self, _: &dyn ClientHost, event: &mut ScreenControlsEvent<'_>) {
        if let Some(first) = event.controls.iter().find(|v| v.name == "first") {
            let mut style = ControlPresentation::new(first.id);
            style.tint = Some(0x3021_4365);
            event.presentation.push(style);
        }
        *self.controls.lock().unwrap() = event.controls.to_vec();
    }
}

impl Page {
    fn get(&self, name: &str) -> ScreenControl {
        self.controls
            .lock()
            .unwrap()
            .iter()
            .find(|v| v.name == name)
            .unwrap()
            .clone()
    }
}

fn with_groups(groups: Vec<Widgets>, check: impl FnOnce(&mut Game<'_>, &Page)) {
    let page = Page {
        groups: Arc::new(Mutex::new(groups)),
        controls: Arc::default(),
    };
    let listener = ModEntry::new("groups", Box::new(page.clone()));
    with_game_of(vec![listener].into(), |game| {
        let saved = widgets::take();
        let narrating = widgets::narrating();
        widgets::set_narrating(true);
        game.apply_screen(Screen::Mod, Some("groups"));
        check(game, &page);
        widgets::set_narrating(narrating);
        widgets::put(saved);
    });
}

fn draw(game: &mut Game<'_>) -> HudBatch {
    let mut batch = HudBatch::scratch([320, 240]);
    assert!(game.draw_screen_with_pre_hook(&mut batch));
    game.draw_screen_with_post_hook(&mut batch);
    game.frames += 1;
    widgets::end_frame(game.frames);
    batch
}

#[test]
#[ignore = "daily"]
fn snapshots_include_clipped_edges_without_exposing_hidden_press_targets() {
    let mut group = Widgets::new();
    group.add_selection_list(SelectionList::new(
        [10.0, 0.0, 108.0, 40.0],
        ["Top", "Middle", "Bottom"].map(Text::literal).into(),
        20.0,
    ));
    group.mouse_scrolled([20.0, 5.0], [0.0, -1.0]);
    let panel = group.add_scroll_panel(ScrollPanel::new(
        [30.0, 40.0, 106.0, 40.0],
        Text::literal("Panel"),
        100.0,
    ));
    let child = group.add_checkbox(Checkbox::new(
        [0.0, 30.0, 100.0, 20.0],
        Text::literal("First"),
        false,
    ));
    assert!(group.in_panel(panel, child));
    with_groups(vec![group], |game, page| {
        let batch = draw(game);
        assert_eq!(page.get("top").rect, [10.0, 0.0, 102.0, 10.0]);
        assert_eq!(page.get("first").rect, [30.0, 70.0, 100.0, 10.0]);
        let mut tint = batch.vertices.iter().filter(|v| v.color == 0x3065_4321);
        assert!(tint.clone().any(|v| v.pos[1] == 80.0));
        assert!(tint.all(|v| (70.0..=80.0).contains(&v.pos[1])));
        assert!(
            !crate::game::key_focus::drawn_targets()
                .iter()
                .any(|t| t.rect == [30.0, 70.0, 100.0, 20.0])
        );
        assert!(
            !widgets::take_last_narration()
                .items
                .iter()
                .any(|item| matches!(&item.what,
                    widgets::What::Checkbox { message, .. } if message == "First"
                ))
        );
    });
}

#[test]
#[ignore = "daily"]
fn removing_a_group_does_not_move_its_tint_to_a_sibling() {
    let mut first = Widgets::new();
    let id = first.add_checkbox(Checkbox::new(
        [10.0, 10.0, 100.0, 20.0],
        Text::literal("First"),
        false,
    ));
    let mut second = first.clone();
    let check = second.checkbox_mut(id).unwrap();
    check.rect[1] = 40.0;
    check.label = Text::literal("Second");
    with_groups(vec![first, second], |game, page| {
        let tinted = |batch: &HudBatch| batch.vertices.iter().any(|v| v.color == 0x3065_4321);
        assert!(tinted(&draw(game)));
        let sibling = page.get("second").id;
        assert_ne!(page.get("first").id, sibling);
        page.groups.lock().unwrap().remove(0);
        assert!(!tinted(&draw(game)));
        assert_eq!(page.get("second").id, sibling);
    });
}
