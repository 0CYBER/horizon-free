//! The keyboard's focus over the Mods screen's list: the row it lands on selects that mod, as
//! `AbstractSelectionList.setFocused` does.
use super::*;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::hud::HudBatch;
use horizon_client::options_ui::Page;
use winit::keyboard::KeyCode;

/// A step of an event loop that is never asked to stop.
struct NoEventLoop;
impl EventLoopCtl for NoEventLoop {
    fn exit(&self) {}
    fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {}
}

/// Draws the open Options screen as frame `frame`: what it registers is the last frame's.
fn draw(game: &mut Game<'_>, frame: u64) {
    let mut batch = HudBatch::new([854, 480], game.settings.gui_scale_inputs());
    game.draw_options(&mut batch);
    widgets::end_frame(frame);
}

#[test]
#[ignore = "daily"]
fn the_keyboard_selects_the_mods_row_it_lands_on() {
    with_client_game(|game| {
        game.screen = Screen::Options;
        game.ui.options.open(false);
        game.ui.options.show(Page::Mods);
        draw(game, 1);
        let rows: Vec<Target> = widgets::last_targets()
            .into_iter()
            .filter(|t| t.kind == Kind::Row)
            .collect();
        assert!(rows.len() >= 2, "the built-in rows: {rows:?}");
        let shown = |game: &Game<'_>| {
            let mods = game.ui.options.mods_screen.as_ref().expect("the Mods screen");
            mods.shown_mod().map(str::to_owned)
        };
        assert_eq!(shown(game), None, "nothing selected yet");

        game.pad.menu.keyboard = true;
        game.pad.menu.focus = Some(rows[0]);
        assert!(game.key_focus_key(&NoEventLoop, KeyCode::ArrowDown));
        assert_eq!(game.pad.menu.focus.map(|f| f.rect), Some(rows[1].rect));
        assert_eq!(shown(game).as_deref(), Some("Minecraft"));

        draw(game, 2);
        assert!(game.key_focus_key(&NoEventLoop, KeyCode::ArrowUp));
        assert_eq!(shown(game).as_deref(), Some("Horizon"));
    });
}
