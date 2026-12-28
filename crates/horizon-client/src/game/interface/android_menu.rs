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
//! Out of this slice: the auxiliary key grid and touch on-screen
//! keyboard (part 9b), and the layout editor (6a/6b/11c). Play touch is
//! part 11a, beside this in `android_touch.rs`.
use super::event_loop::EventLoopCtl;
use super::{Game, Screen};
use std::time::{Duration, Instant};
use winit::event::{Touch, TouchPhase};

/// GUI pixels of two-finger travel per wheel line.
const WHEEL_LINE_PX: f32 = 18.0;
/// A tap runs from the first press to the first lift of the pair.
const TAP_TIME: Duration = Duration::from_millis(400);
const TAP_SLOP_PX: f32 = 12.0;

/// What one touch event asks the virtual mouse to do.
#[derive(Debug, PartialEq)]
enum Intent {
    Move((f32, f32)),
    Press((f32, f32)),
    Release((f32, f32)),
    /// The left press is given up (a second finger landed, or the system
    /// cancelled): release where the pointer sits, click nothing.
    CancelPress,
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
                vec![Intent::CancelPress]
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
                vec![Intent::CancelPress]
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
        *self = Self::default();
        if held {
            vec![Intent::CancelPress]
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
        let intents = self
            .touch_menu
            .on_touch(touch.id, touch.phase, at, Instant::now());
        self.touch_intents(event_loop, intents);
    }

    /// The menu closed under a finger, or another device took over:
    /// release the held press so nothing stays clicked in play.
    pub(super) fn clear_menu_touch(&mut self, event_loop: &dyn EventLoopCtl) {
        let intents = self.touch_menu.clear();
        self.touch_intents(event_loop, intents);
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
                    self.touch_menu.press_active = true;
                    self.pad_pointer_to(event_loop, at);
                    self.pad_pointer_button(event_loop, false, true);
                    self.touch_menu.press_active = false;
                }
                Intent::Release(at) => {
                    self.touch_menu.press_active = true;
                    self.pad_pointer_to(event_loop, at);
                    self.touch_menu.press_active = false;
                    self.pad_pointer_button(event_loop, false, false);
                }
                Intent::CancelPress => {
                    if matches!(self.screen, Screen::Inventory | Screen::Creative) {
                        self.reset_inventory_clicks();
                    }
                    self.pad_pointer_button(event_loop, false, false);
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
            vec![Intent::CancelPress]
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
            vec![Intent::CancelPress]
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
    fn cancel_and_clear_release_without_clicking() {
        let mut touch = MenuTouch::default();
        let now = Instant::now();
        touch.on_touch(1, TouchPhase::Started, at(0.0, 0.0), now);
        assert_eq!(
            touch.on_touch(1, TouchPhase::Cancelled, at(0.0, 0.0), now),
            vec![Intent::CancelPress]
        );
        touch.on_touch(1, TouchPhase::Started, at(0.0, 0.0), now);
        assert_eq!(touch.clear(), vec![Intent::CancelPress]);
        assert_eq!(touch.clear(), Vec::new());
    }
}
