//! The phone's input queue as GPUI's events: fingers, a mouse, and the keys of a keyboard.

use android_activity::input::{
    Axis, ButtonState, InputEvent, KeyAction, KeyEvent, KeyMapChar, Keycode, MetaState,
    MotionAction, MotionEvent, Pointer, Source, ToolType,
};
use android_activity::AndroidApp;
use gpui::{
    point, px, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent,
    TouchEvent, TouchId, TouchPhase,
};

const WHEEL_LINES: f32 = 3.;

/// Turns events into GPUI's, for a surface that starts at `origin`.
#[derive(Default)]
pub(crate) struct Input {
    pub(crate) origin: (i32, i32),
    /// The mouse's buttons that are down.
    pressed: Option<MouseButton>,
    /// The accent of a dead key, for the next letter.
    accent: Option<char>,
}

impl Input {
    pub(crate) fn read(
        &mut self,
        app: &AndroidApp,
        event: &InputEvent,
        scale: f32,
        into: &mut Vec<PlatformInput>,
    ) {
        match event {
            InputEvent::MotionEvent(event) => self.moved(event, scale, into),
            InputEvent::KeyEvent(event) => into.extend(self.key(app, event)),
            _ => {}
        }
    }

    fn at(&self, pointer: &Pointer, scale: f32) -> Point<Pixels> {
        point(
            px((pointer.x() - self.origin.0 as f32) / scale),
            px((pointer.y() - self.origin.1 as f32) / scale),
        )
    }

    fn moved(&mut self, event: &MotionEvent, scale: f32, into: &mut Vec<PlatformInput>) {
        if crate::pad::is(event.source(), Source::Joystick) {
            crate::pad::moved(event);
            return;
        }
        let first = event.pointer_at_index(event.pointer_index());
        let at = self.at(&first, scale);
        if first.tool_type() == ToolType::Mouse {
            self.mouse(event, &first, at, into);
            return;
        }
        let mut touch = |pointer: &Pointer, phase| {
            into.push(PlatformInput::Touch(TouchEvent {
                id: TouchId(pointer.pointer_id() as u64),
                phase,
                position: self.at(pointer, scale),
                ..TouchEvent::default()
            }));
        };
        match event.action() {
            MotionAction::Down | MotionAction::PointerDown => touch(&first, TouchPhase::Started),
            MotionAction::Up | MotionAction::PointerUp => touch(&first, TouchPhase::Ended),
            MotionAction::Move => event.pointers().for_each(|p| touch(&p, TouchPhase::Moved)),
            MotionAction::Cancel => event
                .pointers()
                .for_each(|p| touch(&p, TouchPhase::Cancelled)),
            _ => {}
        }
    }

    fn mouse(
        &mut self,
        event: &MotionEvent,
        pointer: &Pointer,
        position: Point<Pixels>,
        into: &mut Vec<PlatformInput>,
    ) {
        let modifiers = Modifiers::default();
        match event.action() {
            MotionAction::Down => {
                let button = match event.button_state() {
                    ButtonState(1) => MouseButton::Left,
                    ButtonState(2) => MouseButton::Right,
                    _ => return,
                };
                self.pressed = Some(button);
                into.push(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
            }
            MotionAction::Up | MotionAction::Cancel => {
                // GPUI has no cancel for a mouse: a button let go outside everything clicks nothing.
                let position = if event.action() == MotionAction::Cancel {
                    point(px(-1.), px(-1.))
                } else {
                    position
                };
                if let Some(button) = self.pressed.take() {
                    into.push(PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                    }));
                }
            }
            MotionAction::Scroll => into.push(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Lines(point(
                    pointer.axis_value(Axis::Hscroll) * WHEEL_LINES,
                    pointer.axis_value(Axis::Vscroll) * WHEEL_LINES,
                )),
                modifiers,
                ..ScrollEvent::default()
            })),
            MotionAction::Move | MotionAction::HoverMove | MotionAction::HoverEnter => {
                into.push(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: self.pressed,
                    modifiers,
                }));
            }
            _ => {}
        }
    }
}

/// A key press as GPUI names it: what it types is `text`.
pub(crate) fn press(key: &str, text: Option<&str>, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers,
            key: key.into(),
            key_char: text.map(Into::into),
        },
        is_held: false,
        prefer_character_input: text.is_some(),
    })
}

/// The key's name where it isn't what it types.
fn name(code: Keycode) -> Option<&'static str> {
    Some(match code {
        Keycode::Back | Keycode::Escape => "escape",
        Keycode::Enter | Keycode::NumpadEnter | Keycode::DpadCenter => "enter",
        Keycode::Del => "backspace",
        Keycode::ForwardDel => "delete",
        Keycode::Tab => "tab",
        Keycode::DpadUp => "up",
        Keycode::DpadDown => "down",
        Keycode::DpadLeft => "left",
        Keycode::DpadRight => "right",
        Keycode::MoveHome => "home",
        Keycode::MoveEnd => "end",
        Keycode::PageUp => "pageup",
        Keycode::PageDown => "pagedown",
        Keycode::Space => "space",
        _ => return None,
    })
}

impl Input {
    /// A key of a keyboard or a remote. Back is Escape, which closes what is open.
    fn key(&mut self, app: &AndroidApp, event: &KeyEvent) -> Option<PlatformInput> {
        let (code, state) = (event.key_code(), event.meta_state());
        let released = event.action() == KeyAction::Up;
        if crate::pad::pressed(event, !released) {
            return None;
        }
        // Android keeps Back when it isn't answered on release, and a held one asks for more.
        if code == Keycode::Back && !released {
            return None;
        }
        let mut modifiers = Modifiers {
            control: state.ctrl_on(),
            alt: state.alt_on(),
            shift: state.shift_on(),
            platform: state.meta_on(),
            ..Modifiers::default()
        };
        // The right Alt is AltGr, a part of what types a character.
        let shortcut =
            modifiers.control || modifiers.platform || (modifiers.alt && !state.alt_right_on());
        let types = !released && !shortcut && name(code).is_none_or(|key| key == "space");
        let typed = types.then(|| self.typed(app, event, state)).flatten();
        if typed.is_some() {
            modifiers.alt = false;
        }
        let key = match (name(code), character(code, false), typed) {
            (Some(name), ..) => name.to_owned(),
            (None, Some(key), _) => key.to_string(),
            // A key that a US keyboard doesn't have.
            (None, None, typed) => typed?.to_lowercase().to_string(),
        };
        if released && code != Keycode::Back {
            return Some(PlatformInput::KeyUp(KeyUpEvent {
                keystroke: Keystroke {
                    modifiers,
                    key,
                    key_char: None,
                },
            }));
        }
        let text = typed.map(String::from);
        Some(press(&key, text.as_deref(), modifiers))
    }

    /// What a key types on the player's keyboard, after a dead key's accent if there was one.
    fn typed(&mut self, app: &AndroidApp, event: &KeyEvent, state: MetaState) -> Option<char> {
        let code = event.key_code();
        let known = app
            .device_key_character_map(event.device_id())
            .and_then(|map| Ok((map.get(code, state)?, map)));
        let Ok((typed, map)) = known else {
            return character(code, state.shift_on());
        };
        match typed {
            KeyMapChar::Unicode(typed) => {
                let accent = self.accent.take();
                let joined = accent.and_then(|accent| map.get_dead_char(accent, typed).ok()?);
                Some(joined.unwrap_or(typed)).filter(|typed| !typed.is_control())
            }
            KeyMapChar::CombiningAccent(accent) => {
                self.accent = Some(accent);
                None
            }
            // Shift and the like, which leave the accent for the letter.
            KeyMapChar::None => None,
        }
    }
}

/// What a key types on a US keyboard, and so its name for shortcuts.
fn character(code: Keycode, shift: bool) -> Option<char> {
    let code = u32::from(code);
    let (plain, shifted) = match code {
        7..=16 => {
            let at = (code - 7) as usize;
            (b"0123456789"[at], b")!@#$%^&*("[at])
        }
        29..=54 => {
            let letter = b'a' + (code - 29) as u8;
            (letter, letter.to_ascii_uppercase())
        }
        55 => (b',', b'<'),
        56 => (b'.', b'>'),
        62 => (b' ', b' '),
        68 => (b'`', b'~'),
        69 => (b'-', b'_'),
        70 => (b'=', b'+'),
        71 => (b'[', b'{'),
        72 => (b']', b'}'),
        73 => (b'\\', b'|'),
        74 => (b';', b':'),
        75 => (b'\'', b'"'),
        76 => (b'/', b'?'),
        _ => return None,
    };
    Some(char::from(if shift { shifted } else { plain }))
}
