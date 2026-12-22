//! A mouse wheel's notch glides instead of jumping. GPUI moves a scroll area by a whole notch
//! (three lines on Windows) at once; the launcher takes the notch before any scroll area sees it
//! and hands it on in fractions of a line, one a frame, over [`motion::GLIDE`]. Each step is an
//! ordinary wheel event, so every scroll area glides, with a handle or without, turns the lines
//! into pixels with its own line height as it did the whole notch, and a list inside a page still
//! gives the wheel to the page at its end ([`crate::scrollbar::TakeWheel`]).
//!
//! The glide stays where it began, as a browser's wheel scrolling does: its steps go to the point
//! of its first notch, so the pointer moving on to another list does not take the rest with it,
//! and the pointer is put back after each step, so hovers and the cursor stay with it.
//!
//! Trackpads (pixel deltas) pass as they are. Under reduced motion ([`motion::still`]) and in
//! Performance mode a notch jumps, as before. A press ends the glide where it is, and while a
//! button is held (a drag, the scrollbar's thumb) notches jump: a glide would move the pointer
//! back and forth under it.
use crate::motion;
use gpui::{
    canvas, prelude::*, App, DispatchPhase, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
};
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::Instant;

/// The notches still gliding, in lines: what they add up to since the run began on its curve, and
/// how much of it the steps so far scrolled; and the point they scroll, where the first one was.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    began: Instant,
    whole: Point<f32>,
    done: Point<f32>,
    at: Point<Pixels>,
}

impl Run {
    /// A notch of `by` lines at `now`, the pointer `at`: what `run` has left plus the notch, from
    /// here, on a fresh curve, still where `run` began. A notch the other way first takes back
    /// what is left, so the glide turns at once.
    fn add(run: Option<Run>, by: Point<f32>, at: Point<Pixels>, now: Instant) -> Run {
        let (left, at) = run.map_or((Point::default(), at), |run| (run.whole - run.done, run.at));
        Run {
            began: now,
            whole: left + by,
            done: Point::default(),
            at,
        }
    }

    /// The lines to scroll at `now` since the last step, and whether the run ends with them. A
    /// frame late enough to be past the curve's end scrolls all that is left.
    fn step(&mut self, now: Instant) -> (Point<f32>, bool) {
        let t = now.saturating_duration_since(self.began).as_secs_f32() / motion::GLIDE.secs();
        let over = t >= 1.;
        let at = if over {
            self.whole
        } else {
            self.whole * motion::GLIDE.ease(t)
        };
        let by = at - self.done;
        self.done = at;
        (by, over)
    }
}

thread_local! {
    /// The wheel's run, while it glides.
    static RUN: Cell<Option<Run>> = const { Cell::new(None) };
    /// Whether steps are being handed on, one a frame ([`step`]).
    static TICKING: Cell<bool> = const { Cell::new(false) };
    /// While a step is being handed on: the listener lets it through.
    static HANDING: Cell<bool> = const { Cell::new(false) };
    /// Whether a mouse button is held.
    static HELD: Cell<bool> = const { Cell::new(false) };
    /// Whether notches glide: off in Performance mode ([`set_on`]).
    static ON: Cell<bool> = const { Cell::new(true) };
}

/// Notches glide unless `on` is false (Performance mode); set on each frame.
pub fn set_on(on: bool) {
    ON.set(on);
}

fn gliding() -> bool {
    ON.get() && !motion::still()
}

/// Takes the window's wheel notches before any scroll area sees them. The launcher's root paints
/// it first, so its listener runs before all others.
pub fn wheel() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|ev: &ScrollEvent, phase, window, cx| {
                let ScrollDelta::Lines(lines) = ev.delta else {
                    return;
                };
                if phase != DispatchPhase::Capture || HANDING.get() || HELD.get() || !gliding() {
                    return;
                }
                RUN.set(Some(Run::add(
                    RUN.get(),
                    lines,
                    ev.position,
                    Instant::now(),
                )));
                cx.stop_propagation();
                if !TICKING.replace(true) {
                    // The first step right after this event, the rest a frame apart.
                    window.defer(cx, step);
                }
            });
            window.on_mouse_event(|_: &MouseDownEvent, phase, _, _| {
                // A press (the scrollbar's thumb, a page in the sidebar) stops the glide there.
                if phase.capture() {
                    RUN.set(None);
                    HELD.set(true);
                }
            });
            window.on_mouse_event(|_: &MouseUpEvent, phase, _, _| {
                if phase.capture() {
                    HELD.set(false);
                }
            });
            window.on_mouse_event(|ev: &MouseMoveEvent, phase, _, _| {
                // Also a press that began outside the window, or a release it missed.
                if phase.capture() {
                    HELD.set(ev.pressed_button.is_some());
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Hands the run's next step to the window, as a wheel event where the run began.
fn step(window: &mut Window, cx: &mut App) {
    let Some(mut run) = RUN.get() else {
        TICKING.set(false);
        return;
    };
    let (by, over) = run.step(Instant::now());
    RUN.set((!over).then_some(run));
    if by != Point::default() {
        // GPUI takes a wheel event's point as the pointer's; one that moved on since the run
        // began is put back after the step.
        let pointer = window.mouse_position();
        let modifiers = window.modifiers();
        HANDING.set(true);
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: run.at,
                delta: ScrollDelta::Lines(by),
                modifiers,
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }),
            cx,
        );
        HANDING.set(false);
        if pointer != run.at {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: pointer,
                    pressed_button: None,
                    modifiers,
                }),
                cx,
            );
        }
    }
    if over {
        TICKING.set(false);
    } else {
        window.on_next_frame(step);
    }
}

#[cfg(test)]
mod tests {
    use super::{motion, Rubber, Run};
    use gpui::{point, px, Pixels, Point};
    use std::time::{Duration, Instant};

    fn down(y: f32) -> Point<f32> {
        point(0., y)
    }

    /// Where the pointer was for a run's first notch.
    fn here() -> Point<Pixels> {
        point(px(400.), px(300.))
    }

    #[test]
    fn a_drag_back_gives_back_the_pull_before_the_page_moves() {
        use gpui::TouchPhase::{Moved, Started};
        let mut r = Rubber::default();
        let (top, max) = (0., 500.);
        r.scrolled(0., Started, true, top, max);
        // Pulled 100 px past the top: nothing for the page to give back yet.
        r.scrolled(100., Moved, true, top, max);
        assert_eq!(r.take_held(), 0.);
        // 20 px back all goes to the pull.
        r.scrolled(-20., Moved, true, top, max);
        assert_eq!(r.take_held(), -20.);
        // 100 px more: the 80 left of the pull, and the other 20 move the page.
        r.scrolled(-100., Moved, true, top, max);
        assert_eq!(r.take_held(), -80.);
        r.scrolled(-10., Moved, true, -20., max);
        assert_eq!(
            r.take_held(),
            0.,
            "the pull is gone: the page scrolls on its own"
        );
    }

    #[test]
    fn a_glide_stays_where_its_first_notch_was() {
        let t0 = Instant::now();
        let mut run = Run::add(None, down(-3.), here(), t0);
        run.step(t0 + Duration::from_millis(32));
        // The pointer moved on to another list and the wheel turned again: the rest, and this
        // notch, still scroll the first one.
        let elsewhere = point(px(900.), px(120.));
        let then = t0 + Duration::from_millis(32);
        let run = Run::add(Some(run), down(-3.), elsewhere, then);
        assert_eq!(run.at, here());
        // Once the run is over, the next notch begins one where the pointer is.
        assert_eq!(Run::add(None, down(-3.), elsewhere, then).at, elsewhere);
    }

    /// Steps add up to their run in floats: equal to within a thousandth of a line.
    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn a_notch_glides_its_whole_distance_and_ends_on_time() {
        let t0 = Instant::now();
        let mut run = Run::add(None, down(-3.), here(), t0);
        let mut scrolled = 0.;
        let mut steps = 0;
        let mut at = t0;
        loop {
            at += Duration::from_millis(16);
            let (by, over) = run.step(at);
            assert!(by.y <= 0., "every step goes the notch's way");
            scrolled += by.y;
            steps += 1;
            if over {
                break;
            }
        }
        assert!(close(scrolled, -3.), "{scrolled}");
        assert!(
            steps <= motion::GLIDE.ms as usize / 16 + 1,
            "{steps} frames"
        );
    }

    #[test]
    fn a_notch_moves_most_of_the_way_early() {
        let t0 = Instant::now();
        let mut run = Run::add(None, down(-3.), here(), t0);
        let (first, _) = run.step(t0 + motion::GLIDE.duration() / 4);
        assert!(
            first.y < -1.5,
            "ease-out: half the way in a quarter of the time"
        );
    }

    #[test]
    fn a_notch_during_a_glide_adds_to_what_is_left() {
        let t0 = Instant::now();
        let mut run = Run::add(None, down(-3.), here(), t0);
        let (moved, over) = run.step(t0 + Duration::from_millis(48));
        assert!(!over);
        let then = t0 + Duration::from_millis(48);
        let mut run = Run::add(Some(run), down(-3.), here(), then);
        assert!(close(run.whole.y, -6. - moved.y));
        let (rest, over) = run.step(then + motion::GLIDE.duration());
        assert!(over);
        assert!(close(moved.y + rest.y, -6.));
    }

    #[test]
    fn a_notch_the_other_way_turns_the_glide() {
        let t0 = Instant::now();
        let mut run = Run::add(None, down(-3.), here(), t0);
        let (moved, _) = run.step(t0 + Duration::from_millis(16));
        let then = t0 + Duration::from_millis(16);
        let mut run = Run::add(Some(run), down(3.), here(), then);
        let (by, _) = run.step(then + Duration::from_millis(16));
        assert!(by.y > 0., "the next step already goes back");
        let (rest, over) = run.step(then + motion::GLIDE.duration());
        assert!(over);
        assert!(close(moved.y + by.y + rest.y, 0.));
    }

    #[test]
    fn a_late_frame_scrolls_all_that_is_left() {
        let t0 = Instant::now();
        let mut run = Run::add(None, point(-1., -3.), here(), t0);
        let (by, over) = run.step(t0 + Duration::from_secs(2));
        assert!(over);
        assert_eq!(by, point(-1., -3.));
        let (none, _) = run.step(t0 + Duration::from_secs(3));
        assert_eq!(none, Point::default());
    }
}

/// The page's elastic edge, as macOS scrolls it. A finger dragging past the top or the end pulls
/// the page with growing resistance and lets it spring back when lifted; a flick or a wheel that
/// reaches the edge carries its speed into a spring, which overshoots further the faster it came,
/// with less to give the faster it goes, and settles back on its own. The rest of a flick's momentum after the bounce is spent.
/// Off under reduced motion and in Performance mode.
#[derive(Default)]
pub struct Rubber {
    /// How far the page is pulled past its edge, px (positive past the top), and how fast it is
    /// moving, px/s.
    x: f32,
    v: f32,
    /// A finger's drag past the edge, before the resistance.
    raw: f32,
    /// Whether a finger is on the trackpad.
    finger: bool,
    /// The flick that bounced is spent: its later momentum doesn't bounce again.
    spent: bool,
    /// When the last scroll came, and the spring's last step.
    last: Option<Instant>,
    /// The scrolls of the last [`Self::WINDOW`], px, for the speed they arrive with.
    recent: VecDeque<(Instant, f32)>,
    tick: Option<Instant>,
    /// The part of the last scroll, px, that went to giving back the pull: the page must not
    /// move by it too ([`Self::take_held`]).
    held: f32,
}

impl Rubber {
    /// The most a drag pulls the page, however far it goes.
    const LIMIT: f32 = 120.;
    /// The spring: stiffness, and damping a touch under critical so it settles with no wobble
    /// you can see. Started at a speed, it overshoots by about speed / [`Self::REACH`] px.
    const STIFF: f32 = 260.;
    const DAMP: f32 = 30.;
    const REACH: f32 = 42.;
    /// How long the speed of the scrolls is measured over, s: events come in bursts, so one
    /// alone says little about the speed.
    const WINDOW: f32 = 0.08;
    /// The deepest a bounce goes, px, and the overshoot (as the spring alone would give it) at
    /// which it goes half that: a slow flick bounces a little, a fast one not much further.
    const DEEPEST: f32 = 60.;
    const SOFT: f32 = 60.;

    /// The speed the recent scrolls came at, px/s.
    fn speed(&self, now: Instant) -> f32 {
        let Some(&(first, first_dy)) = self.recent.front() else {
            return 0.;
        };
        let span = now.saturating_duration_since(first).as_secs_f32();
        let sum: f32 = self.recent.iter().map(|&(_, dy)| dy).sum();
        // The first scroll covers the time before it; with only one, take it as a frame's.
        if self.recent.len() < 2 || span < 1. / 120. {
            return sum * 60.;
        }
        (sum - first_dy) / span
    }

    /// The speed to start the spring at for an edge met at `speed` px/s: its overshoot grows
    /// with the speed but gives less the faster it is, up to [`Self::DEEPEST`].
    fn bounce(speed: f32) -> f32 {
        let free = speed.abs() / Self::REACH;
        speed.signum() * Self::REACH * Self::DEEPEST * free / (free + Self::SOFT)
    }

    /// Dragged `raw` px past the edge, pulled this far: it gives less the further it goes.
    fn pull(raw: f32) -> f32 {
        let a = raw.abs();
        raw.signum() * Self::LIMIT * a / (a + Self::LIMIT)
    }

    /// The drag that [`Self::pull`] gives `shown` for, to take over a page already pulled.
    fn unpull(shown: f32) -> f32 {
        let a = shown.abs().min(Self::LIMIT - 1.);
        shown.signum() * Self::LIMIT * a / (Self::LIMIT - a)
    }

    /// A scroll of `dy` px (positive up) in `phase`, `precise` from a trackpad, came to a page at
    /// `offset` (0 at the top, `-max` at the end). Returns whether the page must be drawn again.
    pub fn scroll(
        &mut self,
        dy: f32,
        phase: TouchPhase,
        precise: bool,
        offset: f32,
        max: f32,
    ) -> bool {
        gliding() && self.scrolled(dy, phase, precise, offset, max)
    }

    /// [`Self::scroll`] with motion on, whatever the player's system asks for.
    fn scrolled(
        &mut self,
        dy: f32,
        phase: TouchPhase,
        precise: bool,
        offset: f32,
        max: f32,
    ) -> bool {
        let now = Instant::now();
        // A wheel step after a pause starts a new gesture, which may bounce again even if the
        // last one's spring settled while the wheel was still turning.
        if !precise
            && self
                .last
                .is_some_and(|t| now.saturating_duration_since(t).as_millis() > 120)
        {
            self.spent = false;
        }
        self.last = Some(now);
        self.held = 0.;
        while self
            .recent
            .front()
            .is_some_and(|&(t, _)| now.saturating_duration_since(t).as_secs_f32() > Self::WINDOW)
        {
            self.recent.pop_front();
        }
        match phase {
            TouchPhase::Started => {
                // The finger takes the page where it is, bounce and all.
                self.recent.clear();
                self.finger = true;
                self.spent = false;
                self.raw = Self::unpull(self.x);
                self.v = 0.;
                return self.x != 0.;
            }
            TouchPhase::Ended | TouchPhase::Cancelled => return self.lift(),
            _ => {}
        }
        self.recent.push_back((now, dy));
        // `offset` is where the page was before this scroll moves it, so a scroll that crosses
        // the edge counts as meeting it: a flick from mid-page bounces at the speed it arrives
        // with, not only one already resting at the edge. `over` is the part that goes past.
        let land = offset + dy;
        let over = if dy > 0. && land >= -0.5 {
            land.max(0.)
        } else if dy < 0. && land <= -(max - 0.5) {
            (land + max).min(0.)
        } else {
            0.
        };
        let past = over != 0. || (offset >= -0.5 && dy > 0.) || (offset <= -(max - 0.5) && dy < 0.);
        if self.finger && precise {
            if !past && self.raw == 0. {
                return false;
            }
            // Dragging back towards the page gives back the pull first; a drag that only just
            // crosses the edge pulls by the part past it.
            let raw = self.raw + if self.raw == 0. { over } else { dy };
            if self.raw != 0. && dy.signum() != self.raw.signum() {
                // Giving back: the pull takes the scroll up to where it lets go, and only what
                // is left moves the page.
                self.held = if raw.signum() != self.raw.signum() {
                    -self.raw
                } else {
                    dy
                };
            }
            self.raw = if self.raw != 0. && raw.signum() != self.raw.signum() {
                0.
            } else {
                raw
            };
            self.x = Self::pull(self.raw);
            self.v = 0.;
            return true;
        }
        // A flick's momentum or a wheel: the first that meets the edge bounces at its speed.
        if !past || self.spent {
            return false;
        }
        self.spent = true;
        self.v += Self::bounce(self.speed(now));
        true
    }

    /// The finger left the trackpad: a pull springs back. Returns whether the page must be
    /// drawn again. Also heard outside the page ([`Self::scroll`] only hears it over it).
    pub fn lift(&mut self) -> bool {
        if !self.finger {
            return false;
        }
        self.finger = false;
        self.tick = None;
        self.x != 0.
    }

    /// The part of the last scroll, px, that gave back the pull instead of moving the page.
    pub fn take_held(&mut self) -> f32 {
        std::mem::take(&mut self.held)
    }

    /// How far the page is pulled now, in px (positive down from the top), stepping the spring
    /// and asking for frames while it moves.
    pub fn shown(&mut self, window: &mut Window) -> f32 {
        if !gliding() {
            *self = Self::default();
            return 0.;
        }
        if self.finger {
            return self.x;
        }
        if self.x == 0. && self.v == 0. {
            self.tick = None;
            return 0.;
        }
        let now = Instant::now();
        let dt = self
            .tick
            .map_or(1. / 60., |t| now.saturating_duration_since(t).as_secs_f32())
            .min(1. / 30.);
        self.tick = Some(now);
        // Small steps keep the spring steady whatever the frame rate.
        let steps = (dt * 480.).ceil().max(1.);
        let h = dt / steps;
        for _ in 0..steps as usize {
            let a = -Self::STIFF * self.x - Self::DAMP * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
        if self.x.abs() < 0.25 && self.v.abs() < 8. {
            // Settled. A wheel may bounce again; a flick's momentum stays spent until the next
            // touch.
            self.x = 0.;
            self.v = 0.;
            self.tick = None;
            if self.last.is_some_and(|t| t.elapsed().as_millis() > 120) {
                self.spent = false;
            }
            return 0.;
        }
        window.request_animation_frame();
        self.x
    }
}
