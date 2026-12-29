//! The subtitle overlay in the game (`Hud` -> `SubtitleOverlay`): the sound
//! engine reports the sounds it plays while the overlay listens, the HUD
//! renders it (which starts or stops the listening as the "Show Subtitles"
//! option says).
use super::Game;
use horizon_client::{
    hud::HudBatch,
    hud_layout,
    hud_overlays::{SubtitleFrame, SubtitleOverlay, now_ms},
};
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct SubtitleState {
    overlay: RefCell<SubtitleOverlay>,
}
impl Game<'_> {
    /// Feed the sounds the engine reported since the last tick
    /// (`SoundEventListener.onPlaySound`) while the overlay listens.
    pub(super) fn tick_subtitles(&mut self) {
        let mut overlay = self.subtitles.overlay.borrow_mut();
        let listening = overlay.listening();
        self.audio.record_heard = listening;
        let heard = self.audio.take_heard();
        if !listening {
            return;
        }
        let now = now_ms();
        for h in heard {
            let at = h.at.unwrap_or(self.audio.listener);
            overlay.on_play(Some(&h.subtitle), at, h.range, h.looping, now);
        }
    }
    /// The caller selects the layer using the HUD and in-game-screen visibility rule.
    pub(super) fn draw_subtitles(&self, batch: &mut HudBatch) {
        let v = &self.view;
        let frame = SubtitleFrame {
            show: self.settings.show_subtitles,
            position: v.position,
            forward: v.forwards.map(f64::from),
            up: v.up.map(f64::from),
            multiplier: f64::from(self.settings.notification_display_time),
            background: self.settings.text_background(0.8),
            width: batch.width as i32,
            height: batch.height as i32,
        };
        let atlas = &self.gui.atlas;
        let draws = self
            .subtitles
            .overlay
            .borrow_mut()
            .extract(&frame, &atlas.font, now_ms());
        hud_layout::paint(batch, atlas, &draws);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{Screen, native_entity_refs::tests::with_client_game};

    #[test]
    #[ignore = "daily"]
    fn subtitles_draw_over_the_inventory_with_f1() {
        with_client_game(|game| {
            let size = [640, 480];
            game.title = None;
            game.screen = Screen::Inventory;
            game.container = None;
            game.craft_size = 2;
            game.settings.gui_scale = 1;
            game.level.recipe_book.open = [false; 4];
            game.level.recipe_book.filtering = [false; 4];
            game.inventory.fill(None);
            game.recipe_ui.test_viewport = Some(size);
            game.book = None;
            game.sign_edit = None;
            game.ui.hide_gui = true;
            game.settings.show_subtitles = true;
            game.settings.notification_display_time = 10.0;

            let draw_caption = |game: &mut Game<'_>| {
                let position = game.view.position;
                game.subtitles.overlay.get_mut().on_play(
                    Some("subtitles.block.chest.open"),
                    position,
                    16.0,
                    false,
                    now_ms(),
                );
                game.hud_layers(size);
                game.hud_layers_drawn.next_frame();
                game.hud_layer_bounds("minecraft:subtitle_overlay")
                    .is_some()
            };
            assert!(
                draw_caption(game),
                "F1 with an inventory still draws subtitles"
            );

            game.screen = Screen::Playing;
            assert!(!draw_caption(game), "F1 without a screen hides subtitles");

            game.screen = Screen::Inventory;
            game.settings.show_subtitles = false;
            assert!(!draw_caption(game), "disabled subtitles are not drawn");
        });
    }
}
