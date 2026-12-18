//! #23695: a link confirmation asked from a button of Options over the title
//! screen (Mods' Homepage/Issues/License, Accessibility Help, Browse Mods'
//! Open project page) replaces the title for the frame and takes its own
//! clicks and Escape, returning to Options instead of leaving the title up.
use crate::game::native_entity_refs::tests::with_client_game;
use crate::game::{Game, Screen};
use crate::widgets;
use horizon_client::{
    options_ui::{Event, Page},
    title::Mode,
};
use winit::{
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::ControlFlow,
    keyboard::{KeyCode, PhysicalKey},
};

const FRAME: [u32; 2] = [1280, 720];
const URL: &str = "https://example.net/help";

struct TestLoop;
impl crate::game::event_loop::EventLoopCtl for TestLoop {
    fn exit(&self) {}
    fn set_control_flow(&self, _: ControlFlow) {}
}

/// Open the link through the Options event that supplies its parent and trust level.
fn title_confirmation(game: &mut Game<'_>, page: Page, event: Event) {
    let mut title = game.new_title(game.save.root.clone());
    title.mode = Mode::Main;
    game.title = Some(title);
    game.screen = Screen::Playing;
    game.open_options_at(true, page);
    game.handle_option_events(vec![event]).unwrap();
    assert_eq!(game.screen, Screen::ConfirmLink);
    assert!(
        game.title.is_some(),
        "the confirmation keeps the title underneath"
    );
}

fn draw_confirmation(game: &mut Game<'_>) -> Vec<widgets::Widget> {
    let _ = widgets::take();
    let _ = game.hud_layers(FRAME);
    widgets::end_frame(1);
    widgets::last()
}

fn left_press() -> WindowEvent {
    WindowEvent::MouseInput {
        device_id: DeviceId::dummy(),
        state: ElementState::Pressed,
        button: MouseButton::Left,
    }
}

#[test]
#[ignore = "daily"]
fn the_title_confirmation_draws_its_buttons_instead_of_the_titles() {
    with_client_game(|game| {
        title_confirmation(game, Page::Mods, Event::OpenLink(URL.to_owned()));
        // On the title the confirmation draws the menu background, not the
        // in-world one (`draw_confirm_link` picks it by `player`).
        assert!(game.player.is_none(), "the title screen has no player");
        let labels: Vec<String> = draw_confirmation(game)
            .into_iter()
            .map(|w| w.label)
            .collect();
        assert!(labels.contains(&crate::lang::get("gui.yes")));
        assert!(
            labels.contains(&crate::lang::get("gui.copy_link_to_clipboard")),
            "the confirmation's buttons were not drawn; the frame's buttons: {labels:?}"
        );
        assert!(
            labels.contains(&crate::lang::get("gui.no")),
            "the confirmation's No button was not drawn; the frame's buttons: {labels:?}"
        );
        assert!(
            !labels.contains(&crate::lang::get("menu.singleplayer")),
            "the title was drawn instead of the confirmation: {labels:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_title_confirmation_click_answers_it_and_returns_to_options() {
    with_client_game(|game| {
        title_confirmation(game, Page::Mods, Event::OpenLink(URL.to_owned()));
        let no = crate::lang::get("gui.no");
        let button = draw_confirmation(game)
            .into_iter()
            .find(|widget| widget.enabled && widget.label == no)
            .expect("the confirmation must draw an enabled No button");
        game.cursor = (button.x + button.w / 2.0, button.y + button.h / 2.0).into();
        game.handle_window_event_inner(&TestLoop, left_press());
        assert_eq!(
            game.screen,
            Screen::Options,
            "No on the confirmation over the title returns to the Options screen that asked"
        );
        assert_eq!(game.ui.options.page(), Page::Mods);
        assert!(game.title.is_some());
    });
}

#[test]
#[ignore = "daily"]
fn escape_answers_the_title_confirmation_back_to_options() {
    mod_platform::__private::initialize().expect("window key dispatch requires the mod runtime");
    with_client_game(|game| {
        for (page, event) in [
            (Page::Mods, Event::OpenLink(URL.to_owned())),
            (Page::Accessibility, Event::AccessibilityHelp),
        ] {
            title_confirmation(game, page, event);
            // winit owns the private platform fields of KeyEvent. Dispatch its
            // physical fields through the same title guard and mapping as the window.
            for state in [ElementState::Pressed, ElementState::Released] {
                let title_press = game
                    .dispatch_window_key(PhysicalKey::Code(KeyCode::Escape), state, false)
                    .unwrap();
                assert!(!title_press, "the title took Escape over {page:?}");
            }
            assert_eq!(game.screen, Screen::Options, "Escape over {page:?}");
            assert_eq!(game.ui.options.page(), page);
            assert!(game.title.is_some());
        }
    });
}
