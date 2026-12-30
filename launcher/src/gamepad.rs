//! A controller drives the launcher, as a Steam Deck in Game Mode has no keyboard or mouse: the
//! D-pad or the left stick moves the focus (`pad_nav`), A presses what has it, B goes back as
//! Escape does, LB and RB change the page and the right stick scrolls.
//!
//! The pads are read on a thread of their own with gilrs, the library the game reads them with,
//! and every pad counts as one: Steam Input's virtual pad and the Deck's own controls, or two
//! pads on a desk, don't press twice. What they do reaches the window as [`Press`]es.

use crate::pad_nav::{self, Dir, Want};
use crate::{Launcher, Page};
use gpui::{point, px, Context, Window};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// What the pads asked of the launcher.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Press {
    /// The D-pad or the left stick, once when pushed and again while it is held.
    Move(Dir),
    /// A: press the focused control, the way Enter does.
    Activate,
    /// B: back, the way Escape does.
    Back,
    /// LB (-1) or RB (+1): the page before or after this one in the top bar.
    Page(i8),
    /// The right stick, as far as it is pushed each way (up and right positive), sent every
    /// [`TICK`] while it is pushed.
    Scroll(f32, f32),
}

/// How often the thread looks at a held pad: the repeat of a held direction and the right
/// stick's scroll.
pub(crate) const TICK: Duration = Duration::from_millis(16);
/// A held direction moves again after this, then every [`REPEAT_EVERY`].
const REPEAT_AFTER: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(110);
/// How far the left stick goes before it moves the focus.
const STICK_MOVES: f32 = 0.55;
/// The right stick's dead zone.
const STICK_SCROLLS: f32 = 0.2;
/// How far a pushed stick falls back before it lets go. Between this and the thresholds above
/// a stick keeps the direction (or scroll) it already had, so jitter at a threshold does not
/// press again and again: each crossing used to read as a fresh push, bypassing the repeat
/// timing below, and a flickering Activate toggled the focused control (the account chip)
/// open and shut without pause.
const STICK_RELEASES: f32 = 0.35;
const SCROLL_RELEASES: f32 = 0.12;
/// How long a button must be seen held before it presses. A pad whose reported state flickers
/// press/release (a virtual pad behind a real one, say) otherwise activates the focused
/// control at the flicker's rate; a real press is held far longer than this.
const BUTTON_SETTLE: Duration = Duration::from_millis(30);

/// How far the right stick pushed all the way scrolls in a [`TICK`].
const SCROLL_SPEED: f32 = 20.;

impl Launcher {
    /// Starts reading the controllers for this window: their presses act on it while it is in
    /// front, never on a launcher behind the game.
    pub(crate) fn read_controllers(window: &mut Window, cx: &mut Context<Self>) {
        let Some(presses) = start() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(press) = presses.recv().await {
                let pressed =
                    this.update_in(cx, |this, window, cx| this.pad_press(press, window, cx));
                if pressed.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn pad_press(&mut self, press: Press, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        // The focus ring shows, as for Tab.
        crate::KEYBOARD.store(true, Ordering::Relaxed);
        match press {
            Press::Move(dir) => pad_nav::ask(Want::Move(dir), window),
            Press::Activate => pad_nav::ask(Want::Activate, window),
            // Keys and wheel turns reach the launcher as the keyboard's and the mouse's do, so
            // after this update rather than inside it.
            Press::Back => window.defer(cx, |window, cx| pad_nav::key("escape", window, cx)),
            Press::Scroll(x, y) => {
                let by = point(px(-x * SCROLL_SPEED), px(y * SCROLL_SPEED));
                window.defer(cx, move |window, cx| pad_nav::scroll(by, window, cx));
            }
            Press::Page(by) => self.pad_page(by),
        }
        cx.notify();
    }

    /// LB and RB: the page before or after this one in the top bar, round from the last to the
    /// first. Over Settings, from the page under it.
    fn pad_page(&mut self, by: i8) {
        let pages: Vec<Page> = Page::in_top_bar(self.wardrobe_shown())
            .map(|(page, ..)| page)
            .collect();
        let here = if self.page == Page::Settings {
            self.behind
        } else {
            self.page
        };
        let Some(at) = pages.iter().position(|&p| p == here) else {
            return;
        };
        let next = (at as isize + isize::from(by)).rem_euclid(pages.len() as isize) as usize;
        self.go(pages[next]);
    }
}

/// What every pad together holds at one moment, sticks raw: the thresholds (with hysteresis)
/// are the Reader's, which alone knows what was held last.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Held {
    dpad: Option<Dir>,
    /// The left stick, pushed furthest of the pads: (right, up).
    left: (f32, f32),
    a: bool,
    b: bool,
    lb: bool,
    rb: bool,
    /// The right stick, pushed furthest of the pads: (right, up).
    right: (f32, f32),
}

/// One button's hold: when it was first seen down, and whether it has pressed for this hold.
#[derive(Clone, Copy, Default)]
struct ButtonHold {
    since: Option<Instant>,
    emitted: bool,
}

impl ButtonHold {
    /// Whether this hold presses now: held for BUTTON_SETTLE, once per hold. A flicker that
    /// lets go first never presses.
    fn press(&mut self, held: bool, at: Instant) -> bool {
        if !held {
            *self = Self::default();
            return false;
        }
        if self.emitted {
            return false;
        }
        let since = *self.since.get_or_insert(at);
        if at.duration_since(since) >= BUTTON_SETTLE {
            self.emitted = true;
            true
        } else {
            false
        }
    }

    /// Seen down but not yet pressed: the reader keeps ticking so the settle is measured even
    /// when the pad goes quiet.
    fn pending(&self) -> bool {
        self.since.is_some() && !self.emitted
    }
}

/// Turns what the pads hold, moment by moment, into presses: a button counts once it has been
/// held a settle span, a direction when it is pushed and then on repeat.
#[derive(Default)]
struct Reader {
    /// The direction the stick already had, kept through the hysteresis band.
    stick: Option<Dir>,
    /// Whether the right stick is already scrolling, kept through its band likewise.
    scrolling: bool,
    /// A, B, LB, RB, in that order.
    buttons: [ButtonHold; 4],
    /// The direction held last read, when it moved last and whether it has begun repeating.
    moving: Option<(Dir, Instant, bool)>,
    /// What the last read held, for busy(): its direction and scroll.
    last_dir: Option<Dir>,
    last_scroll: (f32, f32),
}

impl Reader {
    fn read(&mut self, now: Held, at: Instant) -> Vec<Press> {
        let mut presses = Vec::new();
        // The D-pad is digital; the stick keeps its direction until it falls back past
        // STICK_RELEASES, so jitter at STICK_MOVES is one push, not many.
        let stick = stick_dir(now.left.0, now.left.1, STICK_MOVES).or_else(|| {
            self.stick
                .filter(|&dir| stick_toward(now.left, dir) >= STICK_RELEASES)
        });
        self.stick = stick;
        let dir = now.dpad.or(stick);
        self.last_dir = dir;
        match (dir, self.moving) {
            (None, _) => self.moving = None,
            (Some(dir), Some((held, since, repeating))) if held == dir => {
                let wait = if repeating {
                    REPEAT_EVERY
                } else {
                    REPEAT_AFTER
                };
                if at.duration_since(since) >= wait {
                    presses.push(Press::Move(dir));
                    self.moving = Some((dir, at, true));
                }
            }
            (Some(dir), _) => {
                presses.push(Press::Move(dir));
                self.moving = Some((dir, at, false));
            }
        }
        if self.buttons[0].press(now.a, at) {
            presses.push(Press::Activate);
        }
        if self.buttons[1].press(now.b, at) {
            presses.push(Press::Back);
        }
        if self.buttons[2].press(now.lb, at) {
            presses.push(Press::Page(-1));
        }
        if self.buttons[3].press(now.rb, at) {
            presses.push(Press::Page(1));
        }
        let reach = now.right.0.hypot(now.right.1);
        if self.scrolling && reach < SCROLL_RELEASES {
            self.scrolling = false;
        }
        if !self.scrolling && reach >= STICK_SCROLLS {
            self.scrolling = true;
        }
        let scroll = if self.scrolling { now.right } else { (0., 0.) };
        self.last_scroll = scroll;
        if scroll != (0., 0.) {
            presses.push(Press::Scroll(scroll.0, scroll.1));
        }
        presses
    }

    /// Whether something is held that acts again without the pad changing: a direction's repeat,
    /// the right stick's scroll, a button still settling.
    fn busy(&self) -> bool {
        self.last_dir.is_some()
            || self.last_scroll != (0., 0.)
            || self.buttons.iter().any(ButtonHold::pending)
    }
}

/// How far (x, y) points toward dir, up positive.
fn stick_toward((x, y): (f32, f32), dir: Dir) -> f32 {
    match dir {
        Dir::Right => x,
        Dir::Left => -x,
        Dir::Up => y,
        Dir::Down => -y,
    }
}

/// The direction of a stick at (x, y), up positive, once it is pushed past past: its
/// larger axis.
fn stick_dir(x: f32, y: f32, past: f32) -> Option<Dir> {
    if x.abs().max(y.abs()) < past {
        None
    } else if x.abs() > y.abs() {
        Some(if x > 0. { Dir::Right } else { Dir::Left })
    } else {
        Some(if y > 0. { Dir::Up } else { Dir::Down })
    }
}

/// Reads what Android told the window of the pads, on a thread of its own as elsewhere.
#[cfg(target_os = "android")]
pub(crate) fn start() -> Option<async_channel::Receiver<Press>> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("controller".into())
        .spawn(move || {
            let (mut reader, mut seen) = (Reader::default(), 0);
            loop {
                let pad = horizon_gpui_android::pad::held(&mut seen, reader.busy().then_some(TICK));
                let dirs = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];
                let held = Held {
                    dpad: (dirs.into_iter().zip(pad.dpad()))
                        .find_map(|(dir, on)| on.then_some(dir)),
                    left: pad.left,
                    a: pad.a,
                    b: pad.b,
                    lb: pad.lb,
                    rb: pad.rb,
                    right: pad.right,
                };
                for press in reader.read(held, Instant::now()) {
                    if tx.send_blocking(press).is_err() {
                        return;
                    }
                }
            }
        })
        .ok()?;
    Some(rx)
}

/// Reads the pads on a thread of its own and hands their presses over the channel. None where
/// gilrs reads no pads (an unsupported platform) or can't start.
#[cfg(not(target_os = "android"))]
pub(crate) fn start() -> Option<async_channel::Receiver<Press>> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("controller".into())
        .spawn(move || {
            // Input only: on Windows even an idle gilrs mixer writes zero
            // vibration every 50 ms, cutting off the running game's motors.
            let mut gilrs = match gilrs::GilrsBuilder::new()
                .with_force_feedback(false)
                .build()
            {
                Ok(gilrs) => gilrs,
                Err(gilrs::Error::NotImplemented(_)) => return,
                Err(e) => {
                    eprintln!("Controllers aren't read: {e}");
                    return;
                }
            };
            let mut reader = Reader::default();
            loop {
                // Asleep until a pad changes, unless what is held acts again by itself.
                let timeout = reader.busy().then_some(TICK);
                let waited = Instant::now();
                if gilrs.next_event_blocking(timeout).is_some() {
                    while gilrs.next_event().is_some() {}
                } else {
                    let rest = TICK.saturating_sub(waited.elapsed());
                    if !rest.is_zero() {
                        // Blocking returned empty early: gilrs' event thread is gone (on macOS its
                        // HID manager would not open or exited), so sleep the rest of the tick
                        // instead of spinning and flooding Scroll while busy().
                        std::thread::sleep(rest);
                    }
                }
                for press in reader.read(held(&gilrs), Instant::now()) {
                    if tx.send_blocking(press).is_err() {
                        return;
                    }
                }
            }
        })
        .ok()?;
    Some(rx)
}

/// What the connected pads hold now, all together.
#[cfg(not(target_os = "android"))]
fn held(gilrs: &gilrs::Gilrs) -> Held {
    use gilrs::{Axis, Button};
    let mut held = Held::default();
    let (mut left, mut right) = ((0f32, 0f32), (0f32, 0f32));
    for (_, pad) in gilrs.gamepads() {
        held.a |= pad.is_pressed(Button::South);
        held.b |= pad.is_pressed(Button::East);
        held.lb |= pad.is_pressed(Button::LeftTrigger);
        held.rb |= pad.is_pressed(Button::RightTrigger);
        let dpad = [
            (Button::DPadUp, Dir::Up),
            (Button::DPadDown, Dir::Down),
            (Button::DPadLeft, Dir::Left),
            (Button::DPadRight, Dir::Right),
        ];
        if let Some(&(_, dir)) = dpad.iter().find(|(b, _)| pad.is_pressed(*b)) {
            held.dpad.get_or_insert(dir);
        }
        // Of several pads, the stick pushed furthest.
        let further = |a: (f32, f32), b: (f32, f32)| {
            if b.0.hypot(b.1) > a.0.hypot(a.1) {
                b
            } else {
                a
            }
        };
        left = further(
            left,
            (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY)),
        );
        right = further(
            right,
            (pad.value(Axis::RightStickX), pad.value(Axis::RightStickY)),
        );
    }
    held.left = left;
    held.right = right;
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_direction_moves_once_then_repeats_and_buttons_press_once() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let down = Held {
            dpad: Some(Dir::Down),
            ..Held::default()
        };
        let mut r = Reader::default();
        assert_eq!(r.read(down, t0), vec![Press::Move(Dir::Down)]);
        // Still held: nothing until the repeat begins, then a move every repeat.
        assert_eq!(r.read(down, ms(300)), vec![]);
        assert_eq!(r.read(down, ms(400)), vec![Press::Move(Dir::Down)]);
        assert_eq!(r.read(down, ms(480)), vec![]);
        assert_eq!(r.read(down, ms(510)), vec![Press::Move(Dir::Down)]);
        // Let go, and A held over several reads presses once, once it has settled.
        let a = Held {
            a: true,
            ..Held::default()
        };
        assert_eq!(r.read(Held::default(), ms(520)), vec![]);
        assert_eq!(r.read(a, ms(530)), vec![]);
        assert_eq!(r.read(a, ms(565)), vec![Press::Activate]);
        assert_eq!(r.read(a, ms(600)), vec![]);
        // Another direction moves at once, without waiting for a repeat.
        let left = Held {
            dpad: Some(Dir::Left),
            ..Held::default()
        };
        assert_eq!(r.read(down, ms(610)), vec![Press::Move(Dir::Down)]);
        assert_eq!(r.read(left, ms(620)), vec![Press::Move(Dir::Left)]);
    }

    #[test]
    fn a_button_that_flickers_never_presses_and_a_held_one_presses_once() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let held = |a: bool| Held {
            a,
            ..Held::default()
        };
        let mut r = Reader::default();
        // Press and let go faster than the settle, again and again: no press, so nothing
        // toggles the focused control at the flicker's rate.
        assert_eq!(r.read(held(true), ms(0)), vec![]);
        assert_eq!(r.read(held(false), ms(10)), vec![]);
        assert_eq!(r.read(held(true), ms(20)), vec![]);
        assert_eq!(r.read(held(false), ms(25)), vec![]);
        assert_eq!(r.read(held(true), ms(30)), vec![]);
        assert_eq!(r.read(held(false), ms(40)), vec![]);
        // Held steadily it presses once the settle passes, and not again while held.
        assert_eq!(r.read(held(true), ms(50)), vec![]);
        assert_eq!(r.read(held(true), ms(85)), vec![Press::Activate]);
        assert_eq!(r.read(held(true), ms(200)), vec![]);
    }

    #[test]
    fn a_stick_jittering_at_its_threshold_is_one_push_not_many() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let push = |x: f32| Held {
            left: (x, 0.),
            ..Held::default()
        };
        let mut r = Reader::default();
        assert_eq!(r.read(push(0.8), ms(0)), vec![Press::Move(Dir::Right)]);
        // Dip under the push threshold but not under the release one: still the same push,
        // so no fresh move and no repeat before its time.
        assert_eq!(r.read(push(0.5), ms(50)), vec![]);
        assert_eq!(r.read(push(0.56), ms(100)), vec![]);
        assert_eq!(r.read(push(0.5), ms(200)), vec![]);
        // Fall back past the release and push again: a fresh push moves at once.
        assert_eq!(r.read(push(0.2), ms(250)), vec![]);
        assert_eq!(r.read(push(0.56), ms(300)), vec![Press::Move(Dir::Right)]);
    }

    #[test]
    fn the_right_stick_scrolls_through_its_hysteresis_band() {
        let t0 = Instant::now();
        let right = |x: f32| Held {
            right: (x, 0.),
            ..Held::default()
        };
        let mut r = Reader::default();
        assert_eq!(r.read(right(0.25), t0), vec![Press::Scroll(0.25, 0.)]);
        // Under the dead zone but not under the release: still scrolling.
        assert_eq!(r.read(right(0.15), t0), vec![Press::Scroll(0.15, 0.)]);
        assert_eq!(r.read(right(0.05), t0), vec![]);
        // Back in the band without passing the dead zone again: not scrolling.
        assert_eq!(r.read(right(0.15), t0), vec![]);
    }

    #[test]
    fn a_stick_points_along_its_larger_axis_once_pushed_far_enough() {
        assert_eq!(stick_dir(0.3, 0.2, STICK_MOVES), None);
        assert_eq!(stick_dir(0.2, 0.9, STICK_MOVES), Some(Dir::Up));
        assert_eq!(stick_dir(-0.8, 0.5, STICK_MOVES), Some(Dir::Left));
        assert_eq!(stick_dir(0.1, -0.7, STICK_MOVES), Some(Dir::Down));
    }
}
