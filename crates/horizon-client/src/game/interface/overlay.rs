//! Registered overlay screens (`horizon_hooks::screens`): drawn over the
//! world, not pausing. The engine opens, closes and draws whichever screen
//! is registered under the current `Screen::Overlay` id and forwards its
//! trigger key, digits, Escape, clicks and trigger release to it; what the
//! screen offers and does is the registering crate's.

use super::*;

use horizon_client::hud::{HudAtlas, HudBatch};
use horizon_hooks::screens::{Canvas, Entry, Host, Key, OverlayScreen};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::PhysicalKey;

impl Game<'_> {
    pub(in crate::game) fn overlay_screen(&self) -> Option<&'static dyn OverlayScreen> {
        match self.screen {
            Screen::Overlay(id) => horizon_hooks::screens::engine::find(id),
            _ => None,
        }
    }

    pub(in crate::game) fn open_overlay_screen(&mut self, screen: &'static dyn OverlayScreen) {
        self.set_screen(Screen::Overlay(screen.id()));
        if self.screen != Screen::Overlay(screen.id()) {
            // A mod's `screen_opening` answered.
            return;
        }
        self.native_input.mappings.release_all();
        self.keys.clear();
        self.left = false;
        self.right = false;
        self.mining = None;
        self.capture(false);
        // Last, so a close or choose asked from `opened` stands.
        screen.opened(self);
    }

    pub(in crate::game) fn close_overlay(&mut self) {
        let overlay = self.overlay_screen();
        self.set_screen(Screen::Playing);
        if matches!(self.screen, Screen::Overlay(_)) {
            // A mod's `screen_opening` kept the overlay.
            return;
        }
        if let Some(overlay) = overlay {
            overlay.closed();
        }
        if self.screen == Screen::Playing {
            self.capture(true);
        }
    }

    /// The screen was already replaced (a server-driven close): deliver
    /// `closed` to the dismissed screen itself, not the current one.
    pub(in crate::game) fn overlay_dismissed(&mut self, id: &'static str) {
        if let Some(screen) = horizon_hooks::screens::engine::find(id) {
            screen.closed();
        }
        self.audio.resume();
        self.capture(true);
    }

    fn trigger_key(screen: &'static dyn OverlayScreen) -> Option<KeyCode> {
        screen.trigger().and_then(|m| {
            horizon_client::keybinds::key_code(horizon_client::keybinds::KeyBinds::default_of(m))
        })
    }

    pub(in crate::game) fn overlay_key(&mut self, key: KeyCode) -> bool {
        if self.screen == Screen::Playing {
            for screen in horizon_hooks::screens::engine::all().iter().copied() {
                if screen.enabled() && Self::trigger_key(screen) == Some(key) {
                    self.open_overlay_screen(screen);
                    return true;
                }
            }
            return false;
        }
        let Some(screen) = self.overlay_screen() else {
            return false;
        };
        if Self::trigger_key(screen) == Some(key) {
            screen.key(Key::Trigger, self);
            return true;
        }
        let slot = match key {
            KeyCode::Digit1
            | KeyCode::Digit2
            | KeyCode::Digit3
            | KeyCode::Digit4
            | KeyCode::Digit5
            | KeyCode::Digit6
            | KeyCode::Digit7
            | KeyCode::Digit8 => (key as u32).wrapping_sub(KeyCode::Digit1 as u32) as usize,
            _ => return false,
        };
        screen.key(Key::Digit(slot as u8), self);
        true
    }

    pub(in crate::game) fn overlay_escape(&mut self) {
        if let Some(screen) = self.overlay_screen() {
            screen.key(Key::Escape, self);
        }
    }

    pub(in crate::game) fn overlay_event(&mut self, event: &WindowEvent) -> bool {
        let Some(screen) = self.overlay_screen() else {
            return false;
        };
        match event {
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Released => {
                match event.physical_key {
                    PhysicalKey::Code(k) => self.overlay_key_released(k),
                    _ => false,
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                screen.click(self);
                true
            }
            _ => false,
        }
    }

    /// A registered overlay screen takes its trigger key let go.
    pub(in crate::game) fn overlay_key_released(&mut self, key: KeyCode) -> bool {
        let Some(screen) = self.overlay_screen() else {
            return false;
        };
        if self.settings.keys.translate(key) == Self::trigger_key(screen).map(Ok) {
            screen.trigger_released(self);
            return true;
        }
        false
    }

    pub(in crate::game) fn overlay_control_name(&self) -> Option<&'static str> {
        self.overlay_screen().map(|s| s.control_name())
    }

    pub(in crate::game) fn draw_overlay(&mut self, batch: &mut HudBatch) {
        let Some(screen) = self.overlay_screen() else {
            return;
        };
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new(screen.id(), screen.title())
        });
        let entries = horizon_hooks::screens::Host::entries(self);
        let mut host = DrawHost {
            entries,
            pending: None,
            refresh_requested: false,
        };
        let cursor = self.cursor.input();
        {
            let mut canvas = OverlayCanvas {
                game: self,
                batch,
                atlas: &self.gui.atlas,
                cursor,
            };
            screen.draw(&mut canvas, &mut host);
        }
        if host.refresh_requested && host.pending.is_none() {
            horizon_hooks::screens::Host::refresh(self);
        }
        match host.pending {
            Some(None) => horizon_hooks::screens::Host::close(self),
            Some(Some(id)) => horizon_hooks::screens::Host::choose(self, &id),
            None => {}
        }
    }
}

struct DrawHost {
    entries: Vec<Entry>,
    pending: Option<Option<String>>,
    refresh_requested: bool,
}

impl Host for DrawHost {
    fn entries(&mut self) -> Vec<Entry> {
        self.entries.clone()
    }

    fn close(&mut self) {
        self.pending = Some(None);
    }

    fn choose(&mut self, id: &str) {
        self.pending = Some(Some(id.to_string()));
    }

    fn refresh(&mut self) {
        self.refresh_requested = true;
    }
}

struct OverlayCanvas<'g, 'a> {
    game: &'a Game<'g>,
    batch: &'a mut HudBatch,
    atlas: &'a HudAtlas,
    cursor: (f32, f32),
}

impl Canvas for OverlayCanvas<'_, '_> {
    fn size(&self) -> (f32, f32) {
        (self.batch.width, self.batch.height)
    }

    fn cursor(&self) -> (f32, f32) {
        self.cursor
    }

    fn quad(&mut self, points: [[f32; 2]; 4], argb: u32) {
        self.batch.fill_quad(self.atlas, points, argb);
    }

    fn text(&mut self, x: f32, y: f32, text: &str, argb: u32, shadow: bool) {
        self.batch.text(self.atlas, text, x, y, argb, shadow);
    }

    fn text_key(&mut self, x: f32, y: f32, key: &str, argb: u32, shadow: bool) {
        self.batch.text_styled(
            self.atlas,
            &horizon_client::text::Text::translate(key, &[]),
            x,
            y,
            argb,
            shadow,
        );
    }

    fn text_width(&self, text: &str) -> f32 {
        HudBatch::text_width(self.atlas, text)
    }

    fn key_text(&self, key: &str) -> String {
        horizon_client::text::Text::translate(key, &[]).plain()
    }

    fn key_width(&self, key: &str) -> f32 {
        HudBatch::text_width(self.atlas, &self.key_text(key))
    }

    fn background(&mut self) {
        self.game.draw_screen_phase(
            self.batch,
            horizon_client::screen_draw::RenderPhase::Background,
        );
    }

    fn foreground(&mut self) {
        self.game.draw_screen_phase(
            self.batch,
            horizon_client::screen_draw::RenderPhase::Foreground,
        );
    }
}
