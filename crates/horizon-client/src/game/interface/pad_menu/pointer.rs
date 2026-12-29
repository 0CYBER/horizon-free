//! The synthetic pointer a controller drives menus with: pointer moves,
//! buttons, wheel and clicks sent to the screen as the mouse events it
//! already handles (a pure move out of `pad_menu.rs`; docs/controllers.md).
use super::super::Game;
use super::super::event_loop::EventLoopCtl;
use super::{StickScrolled, list_amount};
use horizon_client::gamepad::Button;
use horizon_client::widgets::{self, Target};
use mod_api::ScreenAction;
use std::time::Instant;
use winit::{
    event::{DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
    keyboard::KeyCode,
    window::WindowId,
};

impl Game<'_> {
    /// The pointer is over a slot or control.
    pub(super) fn pad_over_target(&self) -> bool {
        let (x, y) = self.cursor.input();
        self.pad_targets().iter().any(|t| {
            let [tx, ty, w, h] = t.rect;
            (tx..tx + w).contains(&x) && (ty..ty + h).contains(&y)
        })
    }

    /// Start the cursor's glide onto `to` (GUI pixels), from wherever it is.
    pub(super) fn pad_glide_to(&mut self, to: (f32, f32)) {
        self.pad.menu.glide = Some((self.cursor.input(), to, Instant::now()));
    }

    /// Send the window a pointer move to `at` (GUI pixels), as the mouse would.
    pub(in crate::game) fn pad_pointer_to(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
    ) {
        let (Some(window), Some(batch)) = (self.window.as_ref(), self.pointer_metrics()) else {
            return;
        };
        let id = window.id();
        let at = (
            at.0.clamp(0.0, batch.width - 1.0),
            at.1.clamp(0.0, batch.height - 1.0),
        );
        let position = batch.window_position(at);
        self.pad_synthetic_event(
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id: DeviceId::dummy(),
                position,
            },
        );
        // Read back what the window made of it, so a real mouse move shows.
        self.pad.menu.pos = Some(self.cursor.input());
    }

    pub(in crate::game) fn pad_pointer_button(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        right: bool,
        pressed: bool,
    ) {
        let Some(id) = self.window.as_ref().map(|w| w.id()) else {
            return;
        };
        self.pad.menu.held[usize::from(right)] = pressed;
        let button = if right {
            MouseButton::Right
        } else {
            MouseButton::Left
        };
        let state = if pressed {
            ElementState::Pressed
        } else {
            ElementState::Released
        };
        self.pad_synthetic_event(
            event_loop,
            id,
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button,
            },
        );
    }

    /// A click (press and release) at a point, the pointer staying there.
    /// A pointer event of the pad's or the keyboard's, as the window would
    /// send it (marked, so it isn't taken for the real mouse). Over a mod's
    /// own screen the pad's reach the mouse hooks, and so does the release of
    /// a press that reached them, wherever the screen has gone since.
    pub(super) fn pad_synthetic_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        event: WindowEvent,
    ) {
        let button = match &event {
            WindowEvent::MouseInput {
                state,
                button: b @ (MouseButton::Left | MouseButton::Right),
                ..
            } => Some((
                usize::from(*b == MouseButton::Right),
                *state == ElementState::Pressed,
            )),
            _ => None,
        };
        let owed = button.is_some_and(|(i, pressed)| !pressed && self.pad.menu.hooked[i]);
        let hear = owed
            || (!self.pad.menu.key_sends && !self.prompt_open() && self.mod_screen().is_some());
        let was = std::mem::replace(&mut self.pad.menu.synthetic, true);
        let heard = std::mem::replace(&mut self.pad.menu.hooks_hear, hear);
        self.handle_window_event(
            event_loop,
            id,
            event,
            super::super::input_trace::InputOrigin::Game,
        );
        self.pad.menu.synthetic = was;
        self.pad.menu.hooks_hear = heard;
        if let Some((i, pressed)) = button {
            self.pad.menu.hooked[i] = pressed && hear;
        }
    }

    /// The event being handled is one the pad or the keyboard's focus made
    /// up (`pad_synthetic_event`), or a registered input source made
    /// (`input_made_pointer_event`), not the window's. A controller's click or
    /// a focused widget's is not the mouse, so the native mods' mouse hooks
    /// skip it, but for the pad's over a mod's own screen (`pad_mod_screen_input`).
    pub(in crate::game) fn pad_synthetic_input(&self) -> bool {
        self.input_made_pointer_event()
    }

    /// The pad's pointer event being handled reaches the mods' mouse hooks as the mouse's does:
    /// a mod's own screen takes its input only through them.
    pub(in crate::game) fn pad_mod_screen_input(&self) -> bool {
        self.pad.menu.hooks_hear
    }

    /// A mod's own screen drew one of its text fields with the focus, in the frame being drawn.
    pub(in crate::game) fn pad_mod_field_drawn(&self) {
        if self.mod_screen().is_some() {
            self.pad.menu.mod_field_drawn.set(widgets::generation() + 1);
        }
    }

    /// A text field of the open mod's screen had the focus in the last drawn frame (or the one
    /// being drawn): the on-screen keyboard types into it.
    pub(in crate::game) fn pad_mod_field_focused(&self) -> bool {
        let at = self.pad.menu.mod_field_drawn.get();
        self.mod_screen().is_some() && at != 0 && at >= widgets::generation()
    }

    pub(super) fn pad_click_at(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
        right: bool,
    ) {
        self.pad_pointer_to(event_loop, at);
        self.pad_pointer_button(event_loop, right, true);
        self.pad_pointer_button(event_loop, right, false);
    }

    /// The wheel event being handled only scrolls (`MenuCursor::stick_scroll`).
    pub(in crate::game) fn pad_stick_scroll(&self) -> bool {
        self.pad.menu.stick_scroll || self.pad.menu.step_scroll
    }

    /// It came from a focus step, so the pointer still decides what scrolls.
    pub(in crate::game) fn pad_step_scroll(&self) -> bool {
        self.pad.menu.step_scroll
    }

    /// The right stick's wheel: in focus mode a list scrolls and the focus
    /// goes with it (`pad_follow_focus`, once the next frame is drawn).
    pub(super) fn pad_stick_wheel(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        focus_mode: bool,
        targets: &[Target],
        [x, y]: [f32; 2],
    ) {
        if !self.pad_binding() && self.pad_screen_action_canceled(ScreenAction::Scroll { x, y }) {
            return;
        }
        if focus_mode && y != 0.0 && self.pad.menu.stick_scrolled.is_none() {
            let amount = self
                .pad
                .menu
                .focus
                .and_then(|f| list_amount(&widgets::last_scroll_areas(), &f.rect));
            self.pad.menu.stick_scrolled = Some(StickScrolled {
                amount,
                screen: self.key_screen(),
                generation: widgets::generation(),
                down: y < 0.0,
                before: targets.iter().map(|t| t.rect).collect(),
            });
        }
        self.pad.menu.stick_scroll = focus_mode;
        self.pad_wheel(event_loop, x, y);
        self.pad.menu.stick_scroll = false;
    }

    pub(super) fn pad_step_wheel(&mut self, event_loop: &dyn EventLoopCtl, button: Button) {
        let y = if button == Button::DPadUp { 1.0 } else { -1.0 };
        self.pad.menu.step_scroll = true;
        self.pad_wheel(event_loop, 0.0, y);
        self.pad.menu.step_scroll = false;
    }

    pub(in crate::game) fn pad_wheel(&mut self, event_loop: &dyn EventLoopCtl, x: f32, y: f32) {
        // Another row can scroll under the armed button's rect.
        self.pad.menu.armed = None;
        let Some(id) = self.window.as_ref().map(|w| w.id()) else {
            return;
        };
        self.pad_synthetic_event(
            event_loop,
            id,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: MouseScrollDelta::LineDelta(x, y),
                phase: TouchPhase::Moved,
            },
        );
    }

    /// Put the pointer where the pad last left it, or on the first target
    /// (focus mode: focus lands there too).
    pub(super) fn pad_take_pointer(&mut self, event_loop: &dyn EventLoopCtl) {
        if self.pad.menu.pos.is_some() {
            return;
        }
        let targets = self.pad_targets();
        let first = self.pad_first_target(&targets);
        if self.pad_focus_mode() && first.is_some() {
            self.pad.menu.focus = first;
            if let Some(target) = first {
                self.pad_focus_selects_row(target);
            }
        }
        let at = first.map_or(self.cursor.input(), |t| t.center());
        self.pad_pointer_to(event_loop, at);
    }

    /// Run `f` with `key` held as a keyboard holds it, in the modifier word
    /// screens read as well as the physical keys, then put both back. The
    /// pad's only way to send Shift or Ctrl, so it can't fall out of step
    /// with what the keyboard sends.
    pub(super) fn pad_with_modifier<T>(
        &mut self,
        key: KeyCode,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let held = horizon_client_input::modifiers::hold(
            &mut self.modifiers,
            &mut self.physical_keys,
            key,
        );
        let result = f(self);
        horizon_client_input::modifiers::restore(
            &mut self.modifiers,
            &mut self.physical_keys,
            held,
        );
        result
    }
}
