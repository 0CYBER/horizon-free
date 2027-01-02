//! The touch layout editor canvas (Android touch input, parts 6a+11c): the
//! built-in controls and the player's own custom buttons over a dimmed
//! backdrop, dragged where they sit in play. The logic is
//! `horizon_client_ui::touch::editor`; this screen only draws it and
//! feeds it the pointer, mouse or finger (menu touch turns a finger into
//! the virtual mouse, so no raw-touch path of its own is needed).
//!
//! Hard rule: edits land in `Game::touch_settings`, the player's own saved
//! layout, never in the merged feed play draws from. Mod buttons therefore
//! never appear here and can never be written into the player's file; play
//! picks edits up through the same merged refresh it already recomputes.
use super::{Game, Screen};
use horizon_client::hud::{HudBatch, rgba};
use horizon_client::text::Text;
use horizon_client::ui;
use horizon_client_ui::touch::editor::{Editor, Selection, picker_entries};
use horizon_client_ui::touch::{Control, Mode, TouchControls};

#[derive(Default)]
pub(super) struct TouchEditor {
    editor: Editor,
    /// Opened from the Controls page: Done goes back there.
    from_options: bool,
    /// An edit landed: only then does closing save, so merely opening the
    /// editor never overwrites the layout file.
    pub(in crate::game) edited: bool,
    /// Key picker open, scrolled to this row; a hardware key press while
    /// open captures that key instead (Escape means unassigned).
    picker: Option<usize>,
    /// The 32-button cap refused an add; shown until the next press.
    cap_notice: bool,
    /// Where a press landed while the key picker was open. Selection or
    /// dismissal waits for the release, so a second finger can still
    /// scroll the picker; None means no tap is pending.
    picker_press: Option<(f32, f32)>,
}

const BUTTON_H: f32 = 20.0;
const GAP: f32 = 4.0;
const FRAME: u32 = 0xFFFF_FF55;

/// The bottom button row: palette step, size, opacity, hide or delete,
/// reset, scheme, Done.
const BUTTONS: usize = 12;

fn buttons((w, h): (f32, f32)) -> Vec<(f32, f32, f32)> {
    let bw = ((w - GAP * (BUTTONS as f32 + 1.0)) / BUTTONS as f32).floor();
    (0..BUTTONS)
        .map(|i| (GAP + i as f32 * (bw + GAP), h - BUTTON_H - GAP, bw))
        .collect()
}

impl Game<'_> {
    /// Opens the editor, from the Controls page (`from_options`) or from
    /// play's Touch settings button.
    pub(super) fn open_touch_editor(&mut self, from_options: bool) {
        if self.player.is_none() || self.title.is_some() {
            return;
        }
        self.set_screen(Screen::TouchEditor);
        if self.screen != Screen::TouchEditor {
            // A mod's `screen_opening` answered.
            return;
        }
        self.native_input.mappings.release_all();
        self.keys.clear();
        self.touch_editor_state = Some(TouchEditor {
            from_options,
            ..TouchEditor::default()
        });
        self.capture(false);
    }

    pub(super) fn close_touch_editor(&mut self) {
        if self.touch_editor_state.as_ref().is_some_and(|e| e.edited) {
            self.save_touch_settings();
        }
        if self
            .touch_editor_state
            .as_ref()
            .is_some_and(|e| e.from_options)
        {
            self.set_screen(Screen::Options);
        } else {
            self.set_screen(Screen::Playing);
        }
        if self.screen == Screen::TouchEditor {
            // A mod's `screen_opening` kept the editor.
            return;
        }
        self.touch_editor_state = None;
        if self.screen == Screen::Playing {
            self.capture(true);
        }
    }

    /// Sanitizes and saves the player's own layout; play refreshes from the
    /// merged feed on its next poll, so no refresh hook is needed here.
    pub(in crate::game) fn save_touch_settings(&mut self) {
        self.touch_settings.sanitize();
        if let Err(e) = self.touch_settings.save(&Self::touch_settings_path()) {
            log::warn!("Horizon: saving touch layout: {e}");
        }
    }

    fn editor_aspect(&self) -> f32 {
        let (w, h) = self.gui_size();
        (w / h.max(1.0)).max(0.1)
    }

    fn editor_point(&self) -> [f32; 2] {
        let (w, h) = self.gui_size();
        let (x, y) = self.cursor.input();
        [x / w.max(1.0), y / h.max(1.0)]
    }

    pub(super) fn draw_touch_editor(&mut self, batch: &mut HudBatch) {
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        batch.fill(atlas, 0.0, 0.0, w, h, rgba(0, 0, 0, 140));
        // The player's own layout only: no merged mod buttons on the canvas.
        let mut controls = TouchControls::with_settings(self.touch_settings.clone());
        controls.shield_available = true;
        controls.viewport(w as u32, h as u32);
        controls.draw(batch, atlas);
        let Some(state) = &self.touch_editor_state else {
            return;
        };
        let editor = state.editor;
        let aspect = self.editor_aspect();
        if let Some(p) = editor.placement(&self.touch_settings, aspect, editor.selected) {
            let [x, y, bw, bh] = p.rect(aspect);
            let (x, y, bw, bh) = (x * w, y * h, bw * w, bh * h);
            let [a, r, g, b] = FRAME.to_be_bytes();
            let c = rgba(r, g, b, a);
            batch.fill(atlas, x - 1.0, y - 1.0, bw + 2.0, 1.0, c);
            batch.fill(atlas, x - 1.0, y + bh, bw + 2.0, 1.0, c);
            batch.fill(atlas, x - 1.0, y, 1.0, bh, c);
            batch.fill(atlas, x + bw, y, 1.0, bh, c);
        }
        let name = editor
            .palette(&self.touch_settings)
            .into_iter()
            .find(|(s, _, _)| *s == editor.selected)
            .map(|(_, name, visible)| {
                // Built-in names translate; a player's own button keeps its name.
                let name = match editor.selected {
                    Selection::BuiltIn(c) => horizon_client::lang::get(match c {
                        Control::Move => "horizon.touch.control.move",
                        Control::Sprint => "horizon.touch.control.sprint",
                        Control::Jump => "horizon.touch.control.jump",
                        Control::Sneak => "horizon.touch.control.sneak",
                        Control::Attack => "horizon.touch.control.attack",
                        Control::Use => "horizon.touch.control.use",
                        Control::Chat => "horizon.touch.control.chat",
                        Control::Pause => "horizon.touch.control.pause",
                        Control::Settings => "horizon.touch.control.settings",
                        Control::Inventory => "horizon.touch.control.inventory",
                        Control::Debug => "horizon.touch.control.debug",
                        Control::Perspective => "horizon.touch.control.perspective",
                        Control::Offhand => "horizon.touch.control.offhand",
                        Control::Shield => "horizon.touch.control.shield",
                    }),
                    Selection::Custom(_) => name,
                };
                if visible {
                    name
                } else {
                    format!(
                        "{name} ({})",
                        horizon_client::lang::get("horizon.touch.editor.hidden")
                    )
                }
            })
            .unwrap_or_default();
        let scheme = horizon_client::lang::get(
            match (self.touch_settings.mode, self.touch_settings.split_controls) {
                (Mode::Crosshair, _) => "horizon.touch.scheme.crosshair",
                (Mode::Tap, _) => "horizon.touch.scheme.tap",
                (Mode::Dpad, false) => "horizon.touch.scheme.dpad_tap",
                (Mode::Dpad, true) => "horizon.touch.scheme.dpad_crosshair",
            },
        );
        let title = Text::literal(format!("{name} · {scheme}"));
        let tw = atlas.font.width_text(&title);
        batch.text_styled(atlas, &title, ((w - tw) / 2.0).floor(), 6.0, u32::MAX, true);
        let hide = match editor.selected {
            Selection::Custom(_) => "horizon.touch.editor.delete",
            Selection::BuiltIn(_) => "horizon.touch.editor.hide",
        };
        let labels = [
            "horizon.touch.editor.prev",
            "horizon.touch.editor.next",
            "horizon.touch.editor.smaller",
            "horizon.touch.editor.bigger",
            "horizon.touch.editor.fainter",
            "horizon.touch.editor.brighter",
            hide,
            "controls.reset",
            "horizon.touch.editor.add",
            "horizon.touch.editor.key",
            "horizon.touch.editor.scheme",
            "gui.done",
        ];
        let hint = Text::translate("horizon.touch.editor.hint", &[]);
        let hw = atlas.font.width_text(&hint);
        let top = buttons((w, h))[0].1;
        batch.text_styled(
            atlas,
            &hint,
            ((w - hw) / 2.0).floor(),
            top - 14.0,
            u32::MAX,
            true,
        );
        for (label, &(x, y, bw)) in labels.iter().zip(&buttons((w, h))) {
            let text = Text::translate(label, &[]);
            let hover = ui::hovered(self.cursor.pixel(), x, y, bw, BUTTON_H);
            ui::button(batch, atlas, x, y, bw, BUTTON_H, &text, true, hover);
        }
        if state.cap_notice {
            let text = Text::translate("horizon.touch.editor.cap", &[]);
            let tw = atlas.font.width_text(&text);
            batch.text_styled(atlas, &text, ((w - tw) / 2.0).floor(), 20.0, u32::MAX, true);
        }
        if let Some(offset) = state.picker {
            let rows = picker_entries();
            let (pw, rh) = ((w * 0.5).min(320.0), 16.0);
            let (px, py) = ((w - pw) / 2.0, 32.0);
            let shown = (((h - py - BUTTON_H - GAP * 2.0) / rh) as usize).clamp(1, 16);
            batch.fill(
                atlas,
                px - 4.0,
                py - 4.0,
                pw + 8.0,
                rh * shown as f32 + 8.0,
                rgba(0, 0, 0, 200),
            );
            for (i, (_, label)) in rows.iter().skip(offset).take(shown).enumerate() {
                let y = py + i as f32 * rh;
                let hover = ui::hovered(self.cursor.pixel(), px, y, pw, rh);
                ui::button(
                    batch,
                    atlas,
                    px,
                    y,
                    pw,
                    rh,
                    &Text::literal(label.clone()),
                    true,
                    hover,
                );
            }
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
    }

    /// A press: a button, else the control under the pointer (right button
    /// resets the selection).
    pub(super) fn touch_editor_press(&mut self, right: bool) {
        if let Some(state) = &mut self.touch_editor_state {
            state.cap_notice = false;
        }
        let cursor = self.cursor.input();
        if self
            .touch_editor_state
            .as_ref()
            .is_some_and(|e| e.picker.is_some())
        {
            if let Some(state) = &mut self.touch_editor_state {
                state.picker_press = Some(cursor);
            }
            return;
        }
        if right {
            if let Some(state) = &mut self.touch_editor_state {
                state.editor.reset_selected(&mut self.touch_settings);
                state.edited = true;
            }
            self.save_touch_settings();
            return;
        }
        for (i, &(x, y, bw)) in buttons(self.gui_size()).iter().enumerate() {
            if !ui::hovered(cursor, x, y, bw, BUTTON_H) {
                continue;
            }
            self.audio.play_button_click();
            if i == BUTTONS - 1 {
                self.close_touch_editor();
                return;
            }
            if let Some(state) = &mut self.touch_editor_state {
                let settings = &mut self.touch_settings;
                match i {
                    0 => state.editor.select_step(settings, -1),
                    1 => state.editor.select_step(settings, 1),
                    2 => state.editor.resize(settings, 0.9),
                    3 => state.editor.resize(settings, 1.0 / 0.9),
                    4 => state.editor.opacity_step(settings, -0.1),
                    5 => state.editor.opacity_step(settings, 0.1),
                    6 => {
                        if !state.editor.delete_custom(settings) {
                            state.editor.toggle_visible(settings);
                        }
                    }
                    7 => state.editor.reset_selected(settings),
                    8 => state.cap_notice = !state.editor.add_custom(settings),
                    9 => {
                        if matches!(state.editor.selected, Selection::Custom(_)) {
                            state.picker = Some(0);
                        }
                    }
                    _ => state.editor.cycle_scheme(settings),
                }
                if i >= 2 {
                    state.edited = true;
                }
            }
            if i >= 2 {
                self.save_touch_settings();
            }
            return;
        }
        let point = self.editor_point();
        let aspect = self.editor_aspect();
        if let Some(state) = &mut self.touch_editor_state {
            state.editor.begin_drag(&self.touch_settings, aspect, point);
        }
    }

    pub(super) fn touch_editor_drag(&mut self) {
        let point = self.editor_point();
        let aspect = self.editor_aspect();
        if let Some(state) = &mut self.touch_editor_state {
            if state.editor.dragging() {
                state.edited = true;
            }
            state
                .editor
                .drag_to(&mut self.touch_settings, aspect, point);
        }
    }

    pub(super) fn touch_editor_release(&mut self, cancelled: bool) {
        let picker_open = self
            .touch_editor_state
            .as_ref()
            .is_some_and(|state| state.picker.is_some());
        if picker_open {
            let press = self
                .touch_editor_state
                .as_mut()
                .and_then(|state| state.picker_press.take());
            if cancelled || press.is_none() {
                let dragged = self
                    .touch_editor_state
                    .as_mut()
                    .is_some_and(|state| state.editor.end_drag());
                if dragged {
                    self.save_touch_settings();
                }
                return;
            }
            let (press_x, press_y) = press.unwrap();
            let cursor = self.cursor.input();
            if (cursor.0 - press_x).hypot(cursor.1 - press_y) > 10.0 {
                return;
            }
            let (w, h) = self.gui_size();
            let rows = picker_entries();
            let offset = self
                .touch_editor_state
                .as_ref()
                .and_then(|state| state.picker)
                .unwrap_or(0);
            let (pw, rh) = ((w * 0.5).min(320.0), 16.0);
            let (px, py) = ((w - pw) / 2.0, 32.0);
            let shown = (((h - py - BUTTON_H - GAP * 2.0) / rh) as usize).clamp(1, 16);
            for i in 0..shown {
                if ui::hovered(cursor, px, py + i as f32 * rh, pw, rh) {
                    if let (Some(state), Some((token, _))) =
                        (&mut self.touch_editor_state, rows.get(offset + i))
                    {
                        state.editor.set_custom_key(&mut self.touch_settings, token);
                        state.picker = None;
                    }
                    self.save_touch_settings();
                    return;
                }
            }
            if let Some(state) = &mut self.touch_editor_state {
                state.picker = None;
            }
            return;
        }
        let dragged = self
            .touch_editor_state
            .as_mut()
            .is_some_and(|state| state.editor.end_drag());
        if dragged {
            self.save_touch_settings();
        }
    }

    /// A second finger or a cancelled touch press gives up the pending
    /// picker tap, so the synthetic release that follows picks nothing and
    /// the wheel can scroll the open picker.
    pub(super) fn touch_editor_cancel_press(&mut self) {
        if let Some(state) = &mut self.touch_editor_state {
            state.picker_press = None;
        }
    }

    /// Hardware key capture while the picker is open: the raw key becomes
    /// the button's token, Escape means unassigned. True when consumed.
    pub(super) fn touch_editor_capture(&mut self, token: &str) -> bool {
        let Some(state) = &mut self.touch_editor_state else {
            return false;
        };
        if state.picker.is_none() {
            return false;
        }
        state.editor.set_custom_key(&mut self.touch_settings, token);
        state.picker = None;
        state.picker_press = None;
        self.save_touch_settings();
        true
    }

    /// The wheel over the canvas resizes the selection.
    pub(super) fn touch_editor_scroll(&mut self, amount: f64) {
        if let Some(state) = &mut self.touch_editor_state {
            if let Some(offset) = &mut state.picker {
                state.picker_press = None;
                let max = picker_entries().len().saturating_sub(1);
                *offset = if amount > 0.0 {
                    offset.saturating_sub(3)
                } else {
                    (*offset + 3).min(max)
                };
                return;
            }
            state.editor.resize(
                &mut self.touch_settings,
                if amount > 0.0 { 1.1 } else { 1.0 / 1.1 },
            );
            state.edited = true;
            self.save_touch_settings();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_fit_the_bottom_without_overlapping() {
        for screen in [(480.0, 270.0), (854.0, 480.0), (240.0, 320.0)] {
            let places = buttons(screen);
            assert_eq!(places.len(), BUTTONS);
            for &(x, y, bw) in &places {
                assert!(x >= 0.0 && x + bw <= screen.0 && y + BUTTON_H <= screen.1);
            }
            for pair in places.windows(2) {
                assert!(pair[0].0 + pair[0].2 <= pair[1].0);
            }
        }
    }
}
