//! `WinScreen` in the game: the poem and credits after leaving the End for
//! the first time (`EndPortalBlock.entityInside` -> `ServerPlayer.showEndCredits`,
//! or a server's `WIN_GAME` event), and the credits from Credits &
//! Attribution.
use super::{Game, Screen};
use horizon_client::{
    Result,
    hud::{EndPortalFill, HudBatch},
    win_screen::{Key, WinScreen},
};
use winit::{
    event::{ElementState, KeyEvent},
    keyboard::{KeyCode, PhysicalKey},
};

/// What closing the screen does (`WinScreen.onFinished`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Finish {
    /// `PERFORM_RESPAWN` sent to the server.
    RemoteRespawn,
    /// Back to Credits & Attribution.
    Options,
    /// Back to the game (`horizon-ctl credits`).
    Closed,
}
pub(super) struct Win {
    screen: WinScreen,
    finish: Finish,
}
impl Game<'_> {
    pub(super) fn open_win_screen(&mut self, poem: bool, finish: Finish) {
        let screen = WinScreen::new(
            poem,
            &self.pack.source,
            &self.options.player_name(),
            &self.gui.atlas.font,
        );
        self.win = Some(Win { screen, finish });
        self.keys.clear();
        self.set_screen(Screen::Win);
        self.capture(false);
    }
    /// Stop the scroll `scroll` pixels in (`horizon-ctl credits ... SCROLL`).
    pub(super) fn hold_win_screen(&mut self, scroll: f32) {
        if let Some(win) = self.win.as_mut() {
            win.screen.hold(scroll);
        }
    }
    /// `WinScreen.isPauseScreen`: only the credits without the poem pause.
    pub(super) fn win_screen_pauses(&self) -> bool {
        self.win.as_ref().is_some_and(|w| !w.screen.poem)
    }
    pub(super) fn draw_win_screen(&mut self, batch: &mut HudBatch) {
        let Some(win) = self.win.as_mut() else {
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            return;
        };
        horizon_client::widgets::begin_screen(|| win.screen.screen_info());
        // `Gui.extractRenderState`'s screen delta (`WinScreen.scroll +=
        // a * scrollSpeed`): the frame's length in game ticks at the
        // level's tick rate, not wall seconds.
        let delta_ticks = self.clock.game_time_delta_ticks();
        let sprite = |n: &str| {
            self.gui
                .atlas
                .sprites
                .get(n)
                .map_or([0.0; 4], |r| [r.u0, r.v0, r.u1 - r.u0, r.v1 - r.v0])
        };
        let fill = EndPortalFill {
            sprites: [
                sprite("environment/end_sky"),
                sprite("entity/end_portal/end_portal"),
            ],
            game_time: horizon_client::gfx::shader_game_time(self.world.game_time, 0.0),
        };
        win.screen.draw_background(batch, &self.gui.atlas, fill);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        self.win
            .as_mut()
            .unwrap()
            .screen
            .draw_contents(batch, &self.gui.atlas, delta_ticks);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
    }
    /// `WinScreen.keyPressed` / `keyReleased`; Escape closes it (`onClose`).
    pub(super) fn win_key(&mut self, event: &KeyEvent) -> Result<()> {
        let PhysicalKey::Code(code) = event.physical_key else {
            return Ok(());
        };
        let pressed = event.state == ElementState::Pressed;
        if code == KeyCode::Escape && pressed {
            return self.close_win_screen();
        }
        let Some(key) = Key::from_code(code) else {
            return Ok(());
        };
        if let Some(win) = self.win.as_mut() {
            win.screen.key(key, pressed);
        }
        Ok(())
    }
    /// `WinScreen.tick`: done once everything has rolled past the top.
    pub(super) fn tick_win_screen(&mut self) -> Result<()> {
        let height = self.gui_size().1;
        if self.win.as_ref().is_some_and(|w| w.screen.finished(height)) {
            self.close_win_screen()?;
        }
        Ok(())
    }
    /// `WinScreen.removed`: the credits music stops. The screen that was
    /// open, if one was.
    pub(super) fn win_screen_removed(&mut self) -> Option<Win> {
        let win = self.win.take()?;
        let credits = mod_api::client::music::Music::credits();
        self.music
            .stop_playing_music(&credits, None, &mut self.audio);
        Some(win)
    }
    /// `WinScreen.respawn` (`onFinished`) and `removed`: the credits music stops.
    pub(super) fn close_win_screen(&mut self) -> Result<()> {
        let Some(win) = self.win_screen_removed() else {
            return Ok(());
        };
        match win.finish {
            Finish::Options => self.set_screen(Screen::Options),
            Finish::Closed if self.title.is_some() => self.set_screen(Screen::Playing),
            Finish::RemoteRespawn | Finish::Closed => {
                if win.finish == Finish::RemoteRespawn {
                    self.remote_respawn();
                }
                self.set_screen(Screen::Playing);
                self.capture(true);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// `WinScreen.scroll += a * scrollSpeed` with `a` the
    /// `getGameTimeDeltaTicks` of the frame (125 ms at a 100 ms tick
    /// target is 1.25 ticks), not wall seconds or the frame's other
    /// elapsed measure.
    #[test]
    #[ignore = "daily"]
    fn win_scroll_advances_by_the_clocks_delta_ticks() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.open_win_screen(true, super::Finish::Closed);
            assert_eq!(game.win.as_ref().unwrap().screen.scroll(), 0.0);
            game.clock.reset();
            assert_eq!(
                game.clock
                    .advance(std::time::Duration::from_millis(125), 100.0),
                1
            );
            game.frame_ticks = 99.0;
            let mut batch = horizon_client::hud::HudBatch::scratch([320, 240]);
            game.draw_win_screen(&mut batch);
            assert_eq!(game.win.as_ref().unwrap().screen.scroll(), 1.25 * 0.5);
        });
    }
}
