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

/// What every pad together holds at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Held {
    dir: Option<Dir>,
    a: bool,
    b: bool,
    lb: bool,
    rb: bool,
    /// The right stick, past its dead zone: (right, up).
    scroll: (f32, f32),
}

/// Turns what the pads hold, moment by moment, into presses: a button counts when it goes down,
/// a direction when it is pushed and then on repeat.
#[derive(Default)]
struct Reader {
    last: Held,
    /// The direction held, when it moved last and whether it has begun repeating.
    moving: Option<(Dir, Instant, bool)>,
}

impl Reader {
    fn read(&mut self, now: Held, at: Instant) -> Vec<Press> {
        let mut presses = Vec::new();
        let last = std::mem::replace(&mut self.last, now);
        match (now.dir, self.moving) {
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
        if now.a && !last.a {
            presses.push(Press::Activate);
        }
        if now.b && !last.b {
            presses.push(Press::Back);
        }
        if now.lb && !last.lb {
            presses.push(Press::Page(-1));
        }
        if now.rb && !last.rb {
            presses.push(Press::Page(1));
        }
        if now.scroll != (0., 0.) {
            presses.push(Press::Scroll(now.scroll.0, now.scroll.1));
        }
        presses
    }

    /// Whether something is held that acts again without the pad changing: a direction's repeat,
    /// the right stick's scroll.
    fn busy(&self) -> bool {
        self.last.dir.is_some() || self.last.scroll != (0., 0.)
    }
}

/// The direction of a stick at (`x`, `y`), up positive, once it is pushed past `past`: its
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

/// Reads the pads on a thread of its own and hands their presses over the channel. None where
/// gilrs reads no pads (an unsupported platform) or can't start.
pub(crate) fn start() -> Option<async_channel::Receiver<Press>> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("controller".into())
        .spawn(move || {
            let mut gilrs = match gilrs::Gilrs::new() {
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
                if gilrs.next_event_blocking(timeout).is_some() {
                    while gilrs.next_event().is_some() {}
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
fn held(gilrs: &gilrs::Gilrs) -> Held {
    use gilrs::{Axis, Button};
    let mut held = Held::default();
    let (mut left, mut right) = ((0f32, 0f32), (0f32, 0f32));
    let mut pad_dir = None;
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
            pad_dir.get_or_insert(dir);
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
    held.dir = pad_dir.or_else(|| stick_dir(left.0, left.1, STICK_MOVES));
    if right.0.hypot(right.1) >= STICK_SCROLLS {
        held.scroll = right;
    }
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
            dir: Some(Dir::Down),
            ..Held::default()
        };
        let mut r = Reader::default();
        assert_eq!(r.read(down, t0), vec![Press::Move(Dir::Down)]);
        // Still held: nothing until the repeat begins, then a move every repeat.
        assert_eq!(r.read(down, ms(300)), vec![]);
        assert_eq!(r.read(down, ms(400)), vec![Press::Move(Dir::Down)]);
        assert_eq!(r.read(down, ms(480)), vec![]);
        assert_eq!(r.read(down, ms(510)), vec![Press::Move(Dir::Down)]);
        // Let go, and A held over several reads presses once.
        let a = Held {
            a: true,
            ..Held::default()
        };
        assert_eq!(r.read(Held::default(), ms(520)), vec![]);
        assert_eq!(r.read(a, ms(530)), vec![Press::Activate]);
        assert_eq!(r.read(a, ms(600)), vec![]);
        // Another direction moves at once, without waiting for a repeat.
        let left = Held {
            dir: Some(Dir::Left),
            ..Held::default()
        };
        assert_eq!(r.read(down, ms(610)), vec![Press::Move(Dir::Down)]);
        assert_eq!(r.read(left, ms(620)), vec![Press::Move(Dir::Left)]);
    }

    #[test]
    fn a_stick_points_along_its_larger_axis_once_pushed_far_enough() {
        assert_eq!(stick_dir(0.3, 0.2, STICK_MOVES), None);
        assert_eq!(stick_dir(0.2, 0.9, STICK_MOVES), Some(Dir::Up));
        assert_eq!(stick_dir(-0.8, 0.5, STICK_MOVES), Some(Dir::Left));
        assert_eq!(stick_dir(0.1, -0.7, STICK_MOVES), Some(Dir::Down));
    }
}
