#![cfg_attr(not(target_os = "android"), allow(dead_code))]
//! Menu touch (Android touch input, parts 9a/11b): a finger in a menu is a
//! direct-position virtual mouse through the pad's synthetic pointer seam
//! (`pad_menu/pointer.rs`), so every screen keeps its mouse behaviour with
//! no touch code of its own. One finger moves and presses, dragging drags;
//! a second finger turns the gesture into a two-finger scroll, and a quick
//! two-finger tap is a right click at the midpoint. Touch clicks are marked
//! synthetic exactly as the pad's are, so native mod mouse hooks skip them
//! except over a mod's own screen.
//!
//! Part 9b adds the auxiliary key grid (the `...` button while touch is
//! active in a menu: Back, Tab, Shift/Ctrl/right-click/F3 latches, the
//! function keys, and the inventory keys) and touch on the existing
//! on-screen keyboard: a tap on a key presses it, the keyboard opens when
//! a tap lands focus in a text field, and its output goes through the
//! pad's sink, so every field types the same. While it is up the system
//! input method stays off (`sync_ime`), so the two keyboards never stack.
//! Aux keys dispatch through the same global and screen key handling as
//! physical keys, never direct screen calls, so each screen's key
//! handling and the bindings stay the single truth.
//!
//! Out of this slice: the layout editor (6a/6b/11c). Play touch is
//! part 11a, beside this in `android_touch.rs`.
use super::event_loop::EventLoopCtl;
use super::{Game, Screen};
use horizon_client::hud::HudBatch;
use std::time::{Duration, Instant};
use winit::event::{Touch, TouchPhase};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

/// GUI pixels of two-finger travel per wheel line.
const WHEEL_LINE_PX: f32 = 18.0;
/// A tap runs from the first press to the first lift of the pair.
const TAP_TIME: Duration = Duration::from_millis(400);
const TAP_SLOP_PX: f32 = 12.0;

/// The aux grid: four columns under the `...` toggle, top right. A latch
/// stays lit until tapped again or the screen changes; the rest press once.
#[derive(Clone, Copy, PartialEq)]
enum Aux {
    /// An action caption, resolved through the game translations.
    Back,
    /// A physical key legend, drawn as written.
    Key(&'static str, KeyCode),
    Shift,
    Ctrl,
    RightClick,
    F3Hold,
}
const AUX_COLS: usize = 4;
const AUX_CELL: (f32, f32) = (64.0, 36.0);
const AUX_GAP: f32 = 6.0;
const AUX_KEYS: &[Aux] = &[
    Aux::Back,
    Aux::Key("Tab", KeyCode::Tab),
    Aux::Shift,
    Aux::Ctrl,
    Aux::RightClick,
    Aux::Key("F3", KeyCode::F3),
    Aux::F3Hold,
    Aux::Key("F1", KeyCode::F1),
    Aux::Key("F2", KeyCode::F2),
    Aux::Key("F5", KeyCode::F5),
    Aux::Key("F11", KeyCode::F11),
    Aux::Key("Q", KeyCode::KeyQ),
    Aux::Key("F", KeyCode::KeyF),
    Aux::Key("E", KeyCode::KeyE),
    Aux::Key("1", KeyCode::Digit1),
    Aux::Key("2", KeyCode::Digit2),
    Aux::Key("3", KeyCode::Digit3),
    Aux::Key("4", KeyCode::Digit4),
    Aux::Key("5", KeyCode::Digit5),
    Aux::Key("6", KeyCode::Digit6),
    Aux::Key("7", KeyCode::Digit7),
    Aux::Key("8", KeyCode::Digit8),
    Aux::Key("9", KeyCode::Digit9),
    Aux::Key("0", KeyCode::Digit0),
];

/// The `...` toggle's rect on a screen `w` GUI pixels wide.
fn aux_toggle(w: f32) -> (f32, f32, f32, f32) {
    (w - 44.0, 8.0, 36.0, 36.0)
}
/// One aux cell's rect, grid hanging below the toggle and shrinking its
/// rows to fit the screen height.
fn aux_cell(w: f32, h: f32, i: usize) -> (f32, f32, f32, f32) {
    let grid_w = AUX_COLS as f32 * AUX_CELL.0 + (AUX_COLS - 1) as f32 * AUX_GAP;
    let x0 = w - 8.0 - grid_w;
    let rows = AUX_KEYS.len().div_ceil(AUX_COLS);
    let avail = (h - 50.0 - 8.0).max(0.0);
    let pitch = (AUX_CELL.1 + AUX_GAP).min(avail / rows as f32);
    let cell_h = (pitch - AUX_GAP).max(1.0);
    (
        x0 + (i % AUX_COLS) as f32 * (AUX_CELL.0 + AUX_GAP),
        50.0 + (i / AUX_COLS) as f32 * pitch,
        AUX_CELL.0,
        cell_h,
    )
}
fn in_rect(at: (f32, f32), r: (f32, f32, f32, f32)) -> bool {
    at.0 >= r.0 && at.0 < r.0 + r.2 && at.1 >= r.1 && at.1 < r.1 + r.3
}

/// The caption one aux cell draws: action captions resolve through the
/// game translations, physical key legends stay as written.
fn aux_caption(aux: Aux) -> std::borrow::Cow<'static, str> {
    match aux {
        Aux::Back => horizon_client::lang::get("gui.back").into(),
        Aux::RightClick => horizon_client::lang::get("key.mouse.right").into(),
        Aux::Key(label, _) => label.into(),
        Aux::Shift => "Shift".into(),
        Aux::Ctrl => "Ctrl".into(),
        Aux::F3Hold => "F3+".into(),
    }
}
/// A caption wider than its cell shrinks to fit, with 4 GUI pixels of
/// padding on each side; a caption that fits draws at full size.
fn aux_label_scale(text_w: f32, cell_w: f32) -> f32 {
    ((cell_w - 8.0) / text_w).min(1.0)
}

/// The logical key and character one aux cell sends: the key as a
/// keyboard reports it, with its character on the press for the letter and
/// digit cells, so text fields and edit shortcuts hear what a keyboard
/// press would type.
fn aux_key_fields(key: KeyCode, pressed: bool) -> (Key, Option<&'static str>) {
    let (logical_key, text) = match key {
        KeyCode::Tab => (Key::Named(NamedKey::Tab), None),
        KeyCode::Escape => (Key::Named(NamedKey::Escape), None),
        KeyCode::F1 => (Key::Named(NamedKey::F1), None),
        KeyCode::F2 => (Key::Named(NamedKey::F2), None),
        KeyCode::F3 => (Key::Named(NamedKey::F3), None),
        KeyCode::F5 => (Key::Named(NamedKey::F5), None),
        KeyCode::F11 => (Key::Named(NamedKey::F11), None),
        KeyCode::KeyQ => (Key::Character("q".into()), Some("q")),
        KeyCode::KeyF => (Key::Character("f".into()), Some("f")),
        KeyCode::KeyE => (Key::Character("e".into()), Some("e")),
        KeyCode::Digit1 => (Key::Character("1".into()), Some("1")),
        KeyCode::Digit2 => (Key::Character("2".into()), Some("2")),
        KeyCode::Digit3 => (Key::Character("3".into()), Some("3")),
        KeyCode::Digit4 => (Key::Character("4".into()), Some("4")),
        KeyCode::Digit5 => (Key::Character("5".into()), Some("5")),
        KeyCode::Digit6 => (Key::Character("6".into()), Some("6")),
        KeyCode::Digit7 => (Key::Character("7".into()), Some("7")),
        KeyCode::Digit8 => (Key::Character("8".into()), Some("8")),
        KeyCode::Digit9 => (Key::Character("9".into()), Some("9")),
        KeyCode::Digit0 => (Key::Character("0".into()), Some("0")),
        _ => (
            Key::Unidentified(winit::keyboard::NativeKey::Unidentified),
            None,
        ),
    };
    (logical_key, if pressed { text } else { None })
}

/// What one touch event asks the virtual mouse to do.
#[derive(Debug, PartialEq)]
enum Intent {
    Move((f32, f32)),
    Press((f32, f32)),
    Release((f32, f32)),
    /// The left press is given up (a second finger landed, or the system
    /// cancelled): release where the pointer sits, click nothing. Carries
    /// whether the held press is the right button, captured before any
    /// state reset can lose it.
    CancelPress(bool),
    Wheel(f32),
    RightClick((f32, f32)),
}

#[derive(Clone, Copy)]
struct Finger {
    id: u64,
    at: (f32, f32),
}

/// The menu-touch gesture state: finger ownership by id, so a second finger
/// can never steal the first finger's drag.
#[derive(Default)]
pub(super) struct MenuTouch {
    /// The finger driving the pointer, its left press held.
    primary: Option<Finger>,
    /// The second finger of a two-finger gesture.
    second: Option<Finger>,
    /// When the gesture's first finger landed (`TAP_TIME` runs from here).
    two_since: Option<Instant>,
    two_start_mid: (f32, f32),
    two_travel: f32,
    /// Where the primary finger landed, so its displacement before the
    /// second finger can be measured against the tap slop.
    primary_start: (f32, f32),
    /// The primary finger moved beyond the tap slop before the second
    /// landed: a drag that a second finger interrupted is never a
    /// two-finger tap, but jitter inside the slop still is.
    primary_moved: bool,
    two_tap: bool,
    wheel_rest: f32,
    /// Fingers still down after a two-finger gesture ended: ignored until
    /// they lift, so the tail of a scroll never becomes a click.
    dead: Vec<u64>,
    /// A touch press is being dispatched: options sliders drag relative to
    /// the grab point instead of jumping to the finger.
    pub(super) press_active: bool,
    /// The aux grid is open; its latches, cleared on screen change.
    aux_open: bool,
    shift_latch: bool,
    ctrl_latch: bool,
    right_latch: bool,
    f3_latch: bool,
    /// The held virtual-mouse press is a right press (right-click latch).
    press_right: bool,
    /// The on-screen keyboard was opened by touch: it stays up without a
    /// controller, and closes when the menu does.
    pub(super) osk_touch: bool,
    /// The screen the latches belong to (`Game::key_screen`).
    screen: u64,
}

impl MenuTouch {
    fn on_touch(
        &mut self,
        id: u64,
        phase: TouchPhase,
        at: (f32, f32),
        now: Instant,
    ) -> Vec<Intent> {
        match phase {
            TouchPhase::Started => self.started(id, at, now),
            TouchPhase::Moved => self.moved(id, at),
            TouchPhase::Ended => self.ended(id, at, now, true),
            TouchPhase::Cancelled => self.ended(id, at, now, false),
        }
    }

    fn started(&mut self, id: u64, at: (f32, f32), now: Instant) -> Vec<Intent> {
        if self.dead.contains(&id)
            || self.primary.is_some_and(|f| f.id == id)
            || self.second.is_some_and(|f| f.id == id)
        {
            return Vec::new();
        }
        match (self.primary, self.second) {
            (None, _) => {
                self.primary = Some(Finger { id, at });
                self.two_since = Some(now);
                self.primary_start = at;
                self.primary_moved = false;
                vec![Intent::Press(at)]
            }
            (Some(_), None) => {
                // The second finger gives up the press and starts a
                // two-finger gesture from the fingers' midpoint; `two_since`
                // stays at the first finger's contact time.
                self.second = Some(Finger { id, at });
                self.two_start_mid = midpoint(self.primary.unwrap().at, at);
                self.two_travel = 0.0;
                self.wheel_rest = 0.0;
                self.two_tap = !self.primary_moved;
                vec![Intent::CancelPress(std::mem::take(&mut self.press_right))]
            }
            (Some(_), Some(_)) => {
                self.dead.push(id);
                Vec::new()
            }
        }
    }

    fn moved(&mut self, id: u64, at: (f32, f32)) -> Vec<Intent> {
        if let Some(primary) = &mut self.primary
            && primary.id == id
        {
            let dx = at.0 - primary.at.0;
            let dy = at.1 - primary.at.1;
            primary.at = at;
            let second = self.second.is_some();
            if !second {
                let start = self.primary_start;
                let disp = (at.0 - start.0).powi(2) + (at.1 - start.1).powi(2);
                if disp.sqrt() >= TAP_SLOP_PX {
                    self.primary_moved = true;
                }
            }
            let (dx, dy) = if second {
                (dx / 2.0, dy / 2.0)
            } else {
                (dx, dy)
            };
            return self.dragged(dx, dy, at);
        }
        if let Some(second) = &mut self.second
            && second.id == id
        {
            let dx = at.0 - second.at.0;
            let dy = at.1 - second.at.1;
            second.at = at;
            return self.dragged(dx / 2.0, dy / 2.0, at);
        }
        Vec::new()
    }

    /// One finger of the gesture moved `(dx, dy)` GUI pixels (halved for the
    /// second finger, so the midpoint's travel is what counts).
    fn dragged(&mut self, dx: f32, dy: f32, at: (f32, f32)) -> Vec<Intent> {
        if self.second.is_none() {
            return vec![Intent::Move(at)];
        }
        self.two_travel += (dx * dx + dy * dy).sqrt();
        // Finger drags down, the list follows: wheel up.
        self.wheel_rest += dy / WHEEL_LINE_PX;
        let lines = self.wheel_rest.trunc();
        if lines == 0.0 {
            return Vec::new();
        }
        self.wheel_rest -= lines;
        vec![Intent::Wheel(lines)]
    }

    fn ended(&mut self, id: u64, at: (f32, f32), now: Instant, clean: bool) -> Vec<Intent> {
        if let Some(pos) = self.dead.iter().position(|d| *d == id) {
            self.dead.remove(pos);
            return Vec::new();
        }
        let was_primary = self.primary.is_some_and(|f| f.id == id);
        let was_second = self.second.is_some_and(|f| f.id == id);
        if !was_primary && !was_second {
            return Vec::new();
        }
        if self.second.is_none() {
            self.primary = None;
            self.two_since = None;
            return if clean {
                vec![Intent::Release(at)]
            } else {
                vec![Intent::CancelPress(std::mem::take(&mut self.press_right))]
            };
        }
        // One finger of a two-finger gesture lifted: the gesture is over.
        // A quick, still pair of fingers was a right click; anything else
        // was a scroll (or a cancel) and clicks nothing. The finger still
        // down is dead until it lifts.
        let primary = self.primary.take().unwrap();
        let second = self.second.take().unwrap();
        let since = self.two_since.take();
        let (lifted, other) = if was_primary {
            (primary, second)
        } else {
            (second, primary)
        };
        // The final position can arrive only on Ended. As in moved(), a
        // single finger's displacement moves the midpoint half as far.
        let last_travel = (at.0 - lifted.at.0).hypot(at.1 - lifted.at.1) / 2.0;
        self.dead.push(other.id);
        if clean
            && self.two_tap
            && self.two_travel + last_travel < TAP_SLOP_PX
            && since.is_some_and(|s| now.duration_since(s) < TAP_TIME)
        {
            vec![Intent::RightClick(midpoint(at, other.at))]
        } else {
            Vec::new()
        }
    }

    /// Release everything (the menu closed under the finger, focus went):
    /// no held button or dead finger survives into the next screen.
    fn clear(&mut self) -> Vec<Intent> {
        let held = self.primary.is_some() && self.second.is_none();
        let right = self.press_right;
        *self = Self::default();
        if held {
            vec![Intent::CancelPress(right)]
        } else {
            Vec::new()
        }
    }
}

fn midpoint(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

impl Game<'_> {
    /// A touch event in a menu: it drives the virtual mouse. Play touch
    /// is part 11a's `play_touch`; the window handler routes by
    /// `pad_in_menu`, so prompts over gameplay take touch and the world
    /// does not.
    pub(super) fn menu_touch(&mut self, event_loop: &dyn EventLoopCtl, touch: Touch) {
        if !self.pad_in_menu() {
            let intents = self.touch_menu.clear();
            self.touch_intents(event_loop, intents);
            return;
        }
        let Some(metrics) = self.pointer_metrics() else {
            return;
        };
        let at = metrics.project(touch.location).input();
        // Latches belong to one screen: a screen change lets them all go,
        // so no modifier or held F3 leaks into the next menu.
        self.touch_menu_screen_changed();
        if self.pad.menu.osk.is_none() {
            self.touch_menu.osk_touch = false;
        }
        if touch.phase == TouchPhase::Started
            && self.touch_aux_tap(event_loop, at, metrics.width, metrics.height)
        {
            return;
        }
        if touch.phase == TouchPhase::Started
            && self.touch_osk_tap(at, metrics.width, metrics.height, metrics.scale)
        {
            return;
        }
        let intents = self
            .touch_menu
            .on_touch(touch.id, touch.phase, at, Instant::now());
        let released = intents.iter().any(|i| matches!(i, Intent::Release(_)));
        self.touch_intents(event_loop, intents);
        // A tap that put focus in a text field opens the keyboard over it,
        // the touch answer to the pad's auto-open. Chat's field always has
        // focus, so the first tap in chat opens it too.
        if released && self.pad.menu.osk.is_none() && self.text_field_focused() {
            self.pad_open_horizon_keyboard();
            self.touch_menu.osk_touch = true;
        }
    }

    /// A tap on the `...` toggle or an open aux cell. Whether it was ours.
    fn touch_aux_tap(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
        w: f32,
        h: f32,
    ) -> bool {
        if in_rect(at, aux_toggle(w)) {
            self.touch_menu.aux_open = !self.touch_menu.aux_open;
            return true;
        }
        if !self.touch_menu.aux_open {
            return false;
        }
        let Some(i) = (0..AUX_KEYS.len()).find(|&i| in_rect(at, aux_cell(w, h, i))) else {
            return false;
        };
        match AUX_KEYS[i] {
            Aux::Shift => self.touch_menu.shift_latch = !self.touch_menu.shift_latch,
            Aux::Ctrl => self.touch_menu.ctrl_latch = !self.touch_menu.ctrl_latch,
            Aux::RightClick => self.touch_menu.right_latch = !self.touch_menu.right_latch,
            Aux::F3Hold => {
                self.touch_menu.f3_latch = !self.touch_menu.f3_latch;
                let latch = self.touch_menu.f3_latch;
                self.touch_aux_dispatch(event_loop, KeyCode::F3, latch);
            }
            Aux::Back => {
                if !self.touch_aux_gated(KeyCode::Escape, true) {
                    let _ = self.pad_back();
                }
            }
            Aux::Key(_, key) => self.touch_aux_key(event_loop, key),
        }
        true
    }

    /// One aux key press and release, dispatched through the same global
    /// and screen key handling as a physical key (`global_key_input`,
    /// `screen_key_input`): the window shortcuts, the debug keys, the mod
    /// screen hooks, menu focus, each screen's own key arm (a dialog's
    /// Tab, Options' binding capture) and binding translation are the
    /// single truth, so a rebound fullscreen key stays rebound and Tab
    /// cycles a dialog's fields. Between the global and screen handling
    /// sit the gates a physical key meets in the window handler: the
    /// loading screen and a closing save consume the event first. Latched
    /// Shift/Ctrl wrap the pair, so Tab is Shift+Tab and Q is Ctrl+Q.
    fn touch_aux_key(&mut self, event_loop: &dyn EventLoopCtl, key: KeyCode) {
        // The F3+ latch owns the hold: tapping the plain F3 cell must not
        // release it under the lit latch; F3+ itself releases.
        if key == KeyCode::F3 && self.touch_menu.f3_latch {
            return;
        }
        self.touch_with_latches(|g| {
            g.touch_aux_dispatch(event_loop, key, true);
            g.touch_aux_dispatch(event_loop, key, false);
        });
    }

    /// Whether the loading screen or a pending closing save consumes this
    /// aux key, the two gates a physical key meets in the window handler.
    fn touch_aux_gated(&mut self, key: KeyCode, pressed: bool) -> bool {
        self.loading_consumes_key(PhysicalKey::Code(key), pressed, false)
            || self.pending_save.is_some()
    }

    /// One aux press or release through the physical key handling. The
    /// physical key state moves as the window handler moves it for a real
    /// key, before the dispatch that reads it.
    fn touch_aux_dispatch(&mut self, event_loop: &dyn EventLoopCtl, key: KeyCode, pressed: bool) {
        if pressed {
            self.physical_keys.insert(key);
        } else {
            self.physical_keys.remove(&key);
        }
        let (logical_key, text) = aux_key_fields(key, pressed);
        if self.global_key_input(key, pressed, false, &logical_key) {
            return;
        }
        if self.touch_aux_gated(key, pressed) {
            return;
        }
        let result = self.screen_key_input(
            event_loop,
            PhysicalKey::Code(key),
            pressed,
            false,
            text,
            &logical_key,
        );
        self.apply_pending_mod_link();
        if let Err(e) = result {
            if self.export.is_some() {
                self.abort_export(Some(e.to_string()));
            }
            self.error = Some(e.into());
            self.exit_on_error(event_loop);
        }
    }

    /// A tap on the open on-screen keyboard. Whether the panel took it.
    fn touch_osk_tap(&mut self, at: (f32, f32), w: f32, h: f32, scale: f32) -> bool {
        if self.pad.menu.osk.is_some() && self.key_screen() != self.pad.menu.osk_screen {
            self.pad.menu.osk = None;
            self.touch_menu.osk_touch = false;
            return false;
        }
        let at_top = self.pad.menu.focus.is_some_and(|f| f.center().1 > h / 2.0)
            || self.screen == super::Screen::Chat;
        let Some(keyboard) = self.pad.menu.osk.as_mut() else {
            return false;
        };
        let (density, w, h) = horizon_client::ui_theme::dp_geometry(w, h, scale);
        let at = (at.0 * scale / density, at.1 * scale / density);
        match keyboard.tap_at(at, w, h, at_top) {
            None => false,
            Some(out) => {
                if let Some(out) = out {
                    self.pad_osk_output(out);
                }
                true
            }
        }
    }

    /// The `...` toggle and, while open, the aux grid, over the menu while
    /// touch is the active input. Latched keys stay lit.
    pub(super) fn draw_touch_aux(&self, batch: &mut HudBatch) {
        if !self.pad_in_menu() || !self.touch_play_active() {
            return;
        }
        let atlas = &self.gui.atlas;
        let w = batch.width;
        let h = batch.height;
        let cell = |batch: &mut HudBatch, r: (f32, f32, f32, f32), label: &str, lit: bool| {
            let plate = if lit { 0xE03A_7CD5 } else { 0xD92B_2B2B };
            batch.fill(atlas, r.0, r.1, r.2, r.3, plate);
            batch.fill(atlas, r.0, r.1, r.2, 1.0, 0xFF8B_8B8B);
            batch.fill(atlas, r.0, r.1 + r.3 - 1.0, r.2, 1.0, 0xFF00_0000);
            let tw = HudBatch::text_width(atlas, label);
            let scale = aux_label_scale(tw, r.2);
            batch.text_styled_scaled(
                atlas,
                &horizon_client::text::Text::literal(label),
                r.0 + (r.2 - tw * scale) / 2.0,
                r.1 + (r.3 - 9.0 * scale) / 2.0,
                u32::MAX,
                true,
                scale,
            );
        };
        cell(batch, aux_toggle(w), "...", self.touch_menu.aux_open);
        if self.touch_menu.aux_open {
            for (i, aux) in AUX_KEYS.iter().enumerate() {
                let lit = match aux {
                    Aux::Shift => self.touch_menu.shift_latch,
                    Aux::Ctrl => self.touch_menu.ctrl_latch,
                    Aux::RightClick => self.touch_menu.right_latch,
                    Aux::F3Hold => self.touch_menu.f3_latch,
                    Aux::Back | Aux::Key(_, _) => false,
                };
                cell(batch, aux_cell(w, h, i), &aux_caption(*aux), lit);
            }
        }
    }

    /// Release the touch menu's latches: another device or a screen change
    /// takes over, so no modifier or held F3 leaks across the handover.
    pub(super) fn release_touch_latches(&mut self) {
        self.touch_menu.aux_open = false;
        self.touch_menu.shift_latch = false;
        self.touch_menu.ctrl_latch = false;
        self.touch_menu.right_latch = false;
        // A screen change or device takeover lets the hold go directly,
        // without dispatching a release into the screen that replaced it.
        if std::mem::take(&mut self.touch_menu.f3_latch) {
            self.physical_keys.remove(&KeyCode::F3);
            self.debug_key(KeyCode::F3, horizon_client::debug_keys::KeyAction::Release);
        }
    }

    /// Release the touch menu latches when the screen changes under them.
    pub(super) fn touch_menu_screen_changed(&mut self) {
        let screen = self.key_screen();
        if self.touch_menu.screen != screen {
            self.touch_menu.screen = screen;
            self.release_touch_latches();
        }
    }

    /// The menu closed under a finger, or another device took over:
    /// release the held press so nothing stays clicked in play.
    pub(super) fn clear_menu_touch(&mut self, event_loop: &dyn EventLoopCtl) {
        self.release_touch_latches();
        if self.touch_menu.osk_touch {
            self.pad.menu.osk = None;
        }
        let intents = self.touch_menu.clear();
        self.touch_intents(event_loop, intents);
    }

    /// Run `f` with the latched Shift/Ctrl held as a keyboard holds them.
    fn touch_with_latches(&mut self, f: impl FnOnce(&mut Self)) {
        match (self.touch_menu.shift_latch, self.touch_menu.ctrl_latch) {
            (true, true) => self.pad_with_modifier(KeyCode::ShiftLeft, |g| {
                g.pad_with_modifier(KeyCode::ControlLeft, f)
            }),
            (true, false) => self.pad_with_modifier(KeyCode::ShiftLeft, f),
            (false, true) => self.pad_with_modifier(KeyCode::ControlLeft, f),
            (false, false) => f(self),
        }
    }

    fn touch_intents(&mut self, event_loop: &dyn EventLoopCtl, intents: Vec<Intent>) {
        for intent in intents {
            match intent {
                Intent::Move(at) => {
                    self.touch_menu.press_active = true;
                    self.pad_pointer_to(event_loop, at);
                    self.touch_menu.press_active = false;
                }
                Intent::Press(at) => {
                    // The right-click latch makes this press a right press;
                    // latched Shift/Ctrl ride it, so shift-click works.
                    self.touch_menu.press_right = std::mem::take(&mut self.touch_menu.right_latch);
                    let right = self.touch_menu.press_right;
                    self.touch_menu.press_active = true;
                    self.pad_pointer_to(event_loop, at);
                    self.touch_with_latches(|g| g.pad_pointer_button(event_loop, right, true));
                    self.touch_menu.press_active = false;
                }
                Intent::Release(at) => {
                    self.touch_menu.press_active = true;
                    self.pad_pointer_to(event_loop, at);
                    self.touch_menu.press_active = false;
                    let right = std::mem::take(&mut self.touch_menu.press_right);
                    self.touch_with_latches(|g| g.pad_pointer_button(event_loop, right, false));
                }
                Intent::CancelPress(right) => {
                    if matches!(self.screen, Screen::Inventory | Screen::Creative) {
                        self.reset_inventory_clicks();
                    }
                    self.touch_editor_cancel_press();
                    self.pad_pointer_button(event_loop, right, false);
                }
                Intent::Wheel(lines) => self.pad_wheel(event_loop, 0.0, lines),
                Intent::RightClick(at) => {
                    self.pad_pointer_to(event_loop, at);
                    self.pad_pointer_button(event_loop, true, true);
                    self.pad_pointer_button(event_loop, true, false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> (f32, f32) {
        (x, y)
    }

    #[test]
    fn tap_presses_and_releases_at_the_finger() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        assert_eq!(
            touch.on_touch(1, TouchPhase::Started, at(10.0, 20.0), now),
            vec![Intent::Press(at(10.0, 20.0))]
        );
        assert_eq!(
            touch.on_touch(1, TouchPhase::Ended, at(11.0, 20.0), now),
            vec![Intent::Release(at(11.0, 20.0))]
        );
    }

    #[test]
    fn drag_moves_the_pointer_and_a_second_finger_cannot_steal_it() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(0.0, 0.0), now);
        assert_eq!(
            touch.on_touch(1, TouchPhase::Moved, at(20.0, 0.0), now),
            vec![Intent::Move(at(20.0, 0.0))]
        );
        // The second finger cancels the press into a scroll gesture; the
        // first finger's later lift clicks nothing.
        assert_eq!(
            touch.on_touch(2, TouchPhase::Started, at(0.0, 50.0), now),
            vec![Intent::CancelPress(false)]
        );
        assert_eq!(
            touch.on_touch(1, TouchPhase::Ended, at(20.0, 0.0), now),
            Vec::new()
        );
        assert_eq!(
            touch.on_touch(2, TouchPhase::Moved, at(0.0, 90.0), now),
            Vec::new()
        );
        assert_eq!(
            touch.on_touch(2, TouchPhase::Ended, at(0.0, 90.0), now),
            Vec::new()
        );
    }

    #[test]
    fn two_finger_drag_scrolls_by_lines() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(0.0, 100.0), now);
        touch.on_touch(2, TouchPhase::Started, at(0.0, 140.0), now);
        // Both fingers down 36 GUI pixels: two wheel lines up in all.
        assert_eq!(
            touch.on_touch(1, TouchPhase::Moved, at(0.0, 136.0), now),
            vec![Intent::Wheel(1.0)]
        );
        assert_eq!(
            touch.on_touch(2, TouchPhase::Moved, at(0.0, 176.0), now),
            vec![Intent::Wheel(1.0)]
        );
    }

    #[test]
    fn horizontal_two_finger_swipe_is_not_a_right_click() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(0.0, 100.0), now);
        touch.on_touch(2, TouchPhase::Started, at(0.0, 140.0), now);
        touch.on_touch(1, TouchPhase::Moved, at(100.0, 100.0), now);
        touch.on_touch(2, TouchPhase::Moved, at(100.0, 140.0), now);
        assert_eq!(
            touch.on_touch(1, TouchPhase::Ended, at(100.0, 100.0), now),
            Vec::new()
        );
    }

    #[test]
    fn quick_two_finger_tap_is_a_right_click() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(10.0, 10.0), now);
        touch.on_touch(2, TouchPhase::Started, at(30.0, 10.0), now);
        assert_eq!(
            touch.on_touch(1, TouchPhase::Ended, at(10.0, 10.0), now),
            vec![Intent::RightClick(at(20.0, 10.0))]
        );
    }

    #[test]
    fn tap_window_starts_with_the_first_finger() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(10.0, 10.0), now);
        let later = now + Duration::from_millis(350);
        assert_eq!(
            touch.on_touch(2, TouchPhase::Started, at(30.0, 10.0), later),
            vec![Intent::CancelPress(false)]
        );
        let end = now + Duration::from_millis(400);
        assert!(
            touch
                .on_touch(2, TouchPhase::Ended, at(30.0, 10.0), end)
                .is_empty()
        );
        assert!(
            touch
                .on_touch(1, TouchPhase::Ended, at(10.0, 10.0), end)
                .is_empty()
        );
    }

    #[test]
    fn either_lift_updates_the_tap_midpoint_and_travel() {
        for (id, start_x) in [(1, 10.0), (2, 30.0)] {
            for (dx, expected) in [
                (4.0, vec![Intent::RightClick(at(22.0, 10.0))]),
                (30.0, Vec::new()),
            ] {
                let mut touch = MenuTouch::default();
                let now = Instant::now();
                touch.on_touch(1, TouchPhase::Started, at(10.0, 10.0), now);
                touch.on_touch(2, TouchPhase::Started, at(30.0, 10.0), now);
                assert_eq!(
                    touch.on_touch(id, TouchPhase::Ended, at(start_x + dx, 10.0), now),
                    expected
                );
            }
        }
    }

    #[test]
    fn jitter_before_second_finger_is_still_a_right_click() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(10.0, 10.0), now);
        touch.on_touch(1, TouchPhase::Moved, at(11.0, 10.0), now);
        touch.on_touch(2, TouchPhase::Started, at(30.0, 10.0), now);
        assert_eq!(
            touch.on_touch(1, TouchPhase::Ended, at(11.0, 10.0), now),
            vec![Intent::RightClick(at(20.5, 10.0))]
        );
    }

    #[test]
    fn aux_grid_cells_do_not_overlap_the_toggle() {
        let toggle = aux_toggle(800.0);
        for i in 0..AUX_KEYS.len() {
            let cell = aux_cell(800.0, 600.0, i);
            assert!(cell.1 >= toggle.1 + toggle.3, "cell {i} under the toggle");
            assert!(cell.0 + cell.2 <= 800.0, "cell {i} off screen");
            assert!(in_rect((cell.0 + 1.0, cell.1 + 1.0), cell));
        }
        for i in 0..AUX_KEYS.len() {
            let cell = aux_cell(426.0, 240.0, i);
            assert!(cell.1 + cell.3 <= 240.0, "cell {i} below a short screen");
        }
        // Back, Tab, Shift, Ctrl lead the grid; digits close it.
        assert!(matches!(AUX_KEYS[0], Aux::Back));
        assert!(matches!(AUX_KEYS[23], Aux::Key("0", KeyCode::Digit0)));
    }

    #[test]
    fn aux_action_captions_resolve_through_translations() {
        assert_eq!(
            aux_caption(Aux::Back),
            horizon_client::lang::get("gui.back")
        );
        assert_eq!(
            aux_caption(Aux::RightClick),
            horizon_client::lang::get("key.mouse.right")
        );
        assert_eq!(aux_caption(Aux::Key("Tab", KeyCode::Tab)), "Tab");
        // A long caption shrinks inside its cell; a short one stays full size.
        assert!(120.0 * aux_label_scale(120.0, AUX_CELL.0) <= AUX_CELL.0 - 8.0);
        assert_eq!(aux_label_scale(20.0, AUX_CELL.0), 1.0);
    }

    #[test]
    fn cancel_and_clear_release_without_clicking() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(0.0, 0.0), now);
        assert_eq!(
            touch.on_touch(1, TouchPhase::Cancelled, at(0.0, 0.0), now),
            vec![Intent::CancelPress(false)]
        );
        touch.on_touch(1, TouchPhase::Started, at(0.0, 0.0), now);
        assert_eq!(touch.clear(), vec![Intent::CancelPress(false)]);
        assert_eq!(touch.clear(), Vec::new());
    }

    #[test]
    fn clear_reports_a_held_right_press_once() {
        let mut touch = MenuTouch {
            press_right: true,
            primary: Some(Finger {
                id: 1,
                at: (0.0, 0.0),
            }),
            ..Default::default()
        };
        assert_eq!(touch.clear(), vec![Intent::CancelPress(true)]);
        assert_eq!(touch.clear(), Vec::new());
    }

    struct NoEventLoop;
    impl EventLoopCtl for NoEventLoop {
        fn exit(&self) {
            unreachable!("a press in a menu does not exit the event loop");
        }
        fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {
            unreachable!("a press in a menu does not change the event loop");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn aux_f11_respects_a_rebound_fullscreen_key() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.title = None;
            game.screen = Screen::Paused;
            let was = game.settings.fullscreen;
            game.settings.keys.set("key.fullscreen", "key.mouse.7");
            game.touch_aux_key(&NoEventLoop, KeyCode::F11);
            assert_eq!(
                game.settings.fullscreen, was,
                "aux F11 toggled after key.fullscreen was rebound"
            );
            game.settings.keys.set("key.fullscreen", "key.keyboard.f11");
            game.touch_aux_key(&NoEventLoop, KeyCode::F11);
            assert_ne!(
                game.settings.fullscreen, was,
                "aux F11 no longer toggles the bound key"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn aux_tab_cycles_a_dialog_field_before_typing() {
        use horizon_core::nbt::Tag;
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            let s = |value: &str| Tag::String(value.into());
            let input = |key: &str, label: &str| {
                Tag::compound([
                    ("type", s("minecraft:text")),
                    ("key", s(key)),
                    ("label", s(label)),
                ])
            };
            let dialog = Tag::compound([
                ("type", s("minecraft:notice")),
                ("title", s("Name")),
                (
                    "inputs",
                    Tag::List(vec![input("first", "First"), input("second", "Second")]),
                ),
            ]);
            game.show_dialog(&dialog);
            game.touch_aux_key(&NoEventLoop, KeyCode::Tab);
            game.touch_aux_key(&NoEventLoop, KeyCode::KeyQ);
            game.touch_aux_key(&NoEventLoop, KeyCode::Tab);
            game.touch_aux_key(&NoEventLoop, KeyCode::KeyQ);
            let status = game.dialog_status();
            assert_eq!(status["open"]["inputs"][0]["value"], "q");
            assert_eq!(status["open"]["inputs"][1]["value"], "q");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn aux_keys_and_back_wait_for_a_pending_world_entry() {
        use horizon_core::nbt::Tag;
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            let s = |value: &str| Tag::String(value.into());
            let input = |key: &str, label: &str| {
                Tag::compound([
                    ("type", s("minecraft:text")),
                    ("key", s(key)),
                    ("label", s(label)),
                ])
            };
            let dialog = Tag::compound([
                ("type", s("minecraft:notice")),
                ("title", s("Name")),
                (
                    "inputs",
                    Tag::List(vec![input("first", "First"), input("second", "Second")]),
                ),
            ]);
            game.show_dialog(&dialog);
            game.pending_entry = Some(crate::game::PendingWorldEntry::StudioReplay(
                std::path::PathBuf::from("trip.mcpr"),
            ));
            game.touch_aux_key(&NoEventLoop, KeyCode::Tab);
            game.touch_aux_key(&NoEventLoop, KeyCode::KeyQ);
            let status = game.dialog_status();
            assert_eq!(status["open"]["inputs"][0]["value"], "");
            assert_eq!(status["open"]["inputs"][1]["value"], "");
            game.touch_menu.aux_open = true;
            let cell = aux_cell(800.0, 600.0, 0);
            let at = (cell.0 + cell.2 / 2.0, cell.1 + cell.3 / 2.0);
            assert!(game.touch_aux_tap(&NoEventLoop, at, 800.0, 600.0));
            assert!(
                game.pending_entry.is_none(),
                "a gated Back cancels the pending entry as Escape does"
            );
        });
    }
}
