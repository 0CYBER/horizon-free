//! What the game controllers hold. Android gives it to the window as keys and as a joystick's moves.

use android_activity::input::{Axis, KeyEvent, Keycode, MotionEvent, Source};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

/// All pads as one, up and right positive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    pub a: bool,
    pub b: bool,
    pub lb: bool,
    pub rb: bool,
    pub left: (f32, f32),
    pub right: (f32, f32),
    /// The D-pad as keys: up, down, left, right.
    keys: [bool; 4],
    /// The D-pad as a stick.
    hat: (f32, f32),
}

impl Pad {
    /// The D-pad: up, down, left, right.
    pub fn dpad(&self) -> [bool; 4] {
        let [up, down, left, right] = self.keys;
        let (x, y) = self.hat;
        [
            up || y > 0.5,
            down || y < -0.5,
            left || x < -0.5,
            right || x > 0.5,
        ]
    }
}

/// What is held, and how often that changed.
static PAD: Mutex<(Pad, u64)> = Mutex::new((
    Pad {
        a: false,
        b: false,
        lb: false,
        rb: false,
        left: (0., 0.),
        right: (0., 0.),
        keys: [false; 4],
        hat: (0., 0.),
    },
    0,
));
static CHANGED: Condvar = Condvar::new();

/// What is held once it is no longer as it was at `seen`, or after `longest`.
pub fn held(seen: &mut u64, longest: Option<Duration>) -> Pad {
    let pad = PAD.lock().unwrap_or_else(PoisonError::into_inner);
    let same = |(_, changes): &mut (Pad, u64)| changes == seen;
    let pad = match longest {
        Some(longest) => {
            let waited = CHANGED.wait_timeout_while(pad, longest, same);
            waited.unwrap_or_else(PoisonError::into_inner).0
        }
        None => (CHANGED.wait_while(pad, same)).unwrap_or_else(PoisonError::into_inner),
    };
    *seen = pad.1;
    pad.0
}

fn change(to: impl FnOnce(&mut Pad)) {
    let mut pad = PAD.lock().unwrap_or_else(PoisonError::into_inner);
    let before = pad.0;
    to(&mut pad.0);
    if pad.0 != before {
        pad.1 += 1;
        CHANGED.notify_all();
    }
}

/// Whether an event's source, which may be several at once, has `kind` among them.
pub(crate) fn is(source: Source, kind: Source) -> bool {
    let kind = u32::from(kind);
    u32::from(source) & kind == kind
}

/// Takes a pad's button; false for the keys of anything else.
pub(crate) fn pressed(event: &KeyEvent, down: bool) -> bool {
    let from_pad = is(event.source(), Source::Gamepad);
    let key = match event.key_code() {
        Keycode::ButtonA => |pad: &mut Pad, down| pad.a = down,
        Keycode::ButtonB => |pad: &mut Pad, down| pad.b = down,
        Keycode::ButtonL1 => |pad: &mut Pad, down| pad.lb = down,
        Keycode::ButtonR1 => |pad: &mut Pad, down| pad.rb = down,
        Keycode::DpadUp if from_pad => |pad: &mut Pad, down| pad.keys[0] = down,
        Keycode::DpadDown if from_pad => |pad: &mut Pad, down| pad.keys[1] = down,
        Keycode::DpadLeft if from_pad => |pad: &mut Pad, down| pad.keys[2] = down,
        Keycode::DpadRight if from_pad => |pad: &mut Pad, down| pad.keys[3] = down,
        _ => return false,
    };
    change(|pad| key(pad, down));
    true
}

pub(crate) fn moved(event: &MotionEvent) {
    let pointer = event.pointer_at_index(0);
    let stick = |x, y| (pointer.axis_value(x), -pointer.axis_value(y));
    change(|pad| {
        pad.left = stick(Axis::X, Axis::Y);
        pad.right = stick(Axis::Z, Axis::Rz);
        pad.hat = stick(Axis::HatX, Axis::HatY);
    });
}

/// Nothing is held any more: another app is in front, which gets the releases.
pub(crate) fn clear() {
    change(|pad| *pad = Pad::default());
}
