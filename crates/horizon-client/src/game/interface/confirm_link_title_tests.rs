//! #23695: a link confirmation asked from a button of Options over the title
//! screen (Mods' Homepage/Issues/License, Accessibility Help, Browse Mods'
//! Open project page) replaces the title for the frame and takes its own
//! clicks and Escape, returning to Options instead of leaving the title up.
use crate::game::native_entity_refs::tests::with_client_game;
use crate::game::{Game, Screen};
use crate::widgets;
use horizon_client::{confirm_screen::confirm_link_layout, title::Mode};
use winit::{
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::ControlFlow,
    keyboard::KeyCode,
};

const FRAME: [u32; 2] = [1280, 720];
const URL: &str = "https://example.net/help";

struct TestLoop;
impl crate::game::event_loop::EventLoopCtl for TestLoop {
    fn exit(&self) {}
    fn set_control_flow(&self, _: ControlFlow) {}
}

/// The title screen with the untrusted-link confirmation the Mods and
/// Accessibility buttons ask for over it (`confirm_untrusted_link`).
fn title_confirmation(game: &mut Game<'_>) {
    let mut title = game.new_title(game.save.root.clone());
    title.mode = Mode::Main;
    game.title = Some(title);
    game.screen = Screen::Playing;
    game.confirm_untrusted_link(URL, Screen::Options);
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
        title_confirmation(game);
        // On the title the confirmation draws the menu background, not the
        // in-world one (`draw_confirm_link` picks it by `player`).
        assert!(game.player.is_none(), "the title screen has no player");
        let _ = widgets::take();
        let _ = game.hud_layers(FRAME);
        widgets::end_frame(1);
        let labels: Vec<String> = widgets::last().into_iter().map(|w| w.label).collect();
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
        title_confirmation(game);
        let layout = confirm_link_layout(&game.gui.atlas, game.gui_size(), URL, false);
        let (x, y) = layout.buttons[2];
        game.cursor = (x + 50.0, y + 10.0).into();
        game.handle_window_event_inner(&TestLoop, left_press());
        assert_eq!(
            game.screen,
            Screen::Options,
            "No on the confirmation over the title returns to the Options screen that asked"
        );
    });
}

#[test]
#[ignore = "daily"]
fn escape_answers_the_title_confirmation_back_to_options() {
    with_client_game(|game| {
        title_confirmation(game);
        // `key_pressed` alone would answer the confirmation even if the title
        // kept the input; this pins the dispatch that lets the press reach it.
        assert_eq!(game.screen, Screen::ConfirmLink);
        assert!(
            !game.title_input_active(),
            "the confirmation over the title takes the input from the title"
        );
        game.key_pressed(KeyCode::Escape, KeyCode::Escape).unwrap();
        assert_eq!(
            game.screen,
            Screen::Options,
            "Escape on the confirmation over the title returns to the Options screen that asked"
        );
    });
}
