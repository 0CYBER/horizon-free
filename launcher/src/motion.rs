//! The launcher's motion, as the website's launcher plays it (horizon-site's `launcher.css` and
//! Tailwind's defaults): hovers ease over the design's quick curve (150 ms,
//! `cubic-bezier(0.4, 0, 0.2, 1)`); toasts and a new page arrive as `hzl-pop` does (a fade and a
//! 6 px rise over 200 ms); a switch eases between off and on ([`settle`]); a mouse wheel's notch
//! glides over `move` ([`GLIDE`], [`crate::glide`]). Under reduced motion
//! ([`crate::sky::motion`]) nothing moves: everything is drawn where it ends. Menus and dialogs
//! come in by [`appear`], plain styles the render works out each frame: an animation inside a
//! `deferred` menu kept its first frame (invisible) under GPUI Fast.
use gpui::{px, Animation, AnimationExt, AnyElement, Div, ElementId, IntoElement, Styled};
use horizon_theme as tokens;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

/// `hzl-pop`: `0.2s cubic-bezier(0.2, 0.7, 0.2, 1)`, from transparent and 6 px lower.
pub const POP: tokens::Motion = tokens::Motion {
    name: "pop",
    ms: 200,
    curve: [0.2, 0.7, 0.2, 1.],
};
pub const POP_RISE: f32 = 6.;

/// A new page: as [`POP`], a little longer and from further down, so the switch reads.
pub const PAGE: tokens::Motion = tokens::Motion {
    name: "page",
    ms: 260,
    curve: [0.2, 0.7, 0.2, 1.],
};
pub const PAGE_RISE: f32 = 12.;

/// A mouse wheel's notch: `move`, the design's ease-out with a long tail (240 ms), so most of the
/// notch is there within a few frames.
pub const GLIDE: tokens::Motion = tokens::MOVE;

/// The site's card lift: a spring that settles from a little past where it lands
/// (`cubic-bezier(.22,.9,.3,1.24)`; `bezier` does not clamp y, so the overshoot plays).
pub const SPRING: tokens::Motion = tokens::Motion {
    name: "spring",
    ms: 260,
    curve: [0.22, 0.9, 0.3, 1.24],
};

/// How far a lifting card rises, and how far a pressed control sinks, in px.
pub const LIFT: f32 = 3.;
pub const PRESS: f32 = 1.;

/// Whether the player's system asks for reduced motion (or `HORIZON_LAUNCHER_MOTION=off`).
pub fn still() -> bool {
    crate::sky::motion() == crate::sky::Motion::Still
}

/// `motion` as GPUI plays it: its length on its own curve; at its end from the first frame under
/// reduced motion.
pub fn eased(motion: tokens::Motion) -> Animation {
    eased_as(motion, still())
}

fn eased_as(motion: tokens::Motion, still: bool) -> Animation {
    let animation = Animation::new(motion.duration());
    if still {
        return animation.with_easing(|_| 1.);
    }
    animation.with_easing(move |t| motion.ease(t))
}

thread_local! {
    /// What [`appear`] is showing, with when it appeared and the last frame that drew it.
    static SHOWN: RefCell<HashMap<String, (Instant, u64)>> = RefCell::new(HashMap::new());
    /// What [`became`] has seen of each state, with when it last changed.
    static STATES: RefCell<HashMap<String, (bool, Option<Instant>)>> = RefCell::new(HashMap::new());
    /// What [`toward`] has of each state: which way it is going, where it set out from, and when.
    static TOWARD: RefCell<HashMap<String, Toward>> = RefCell::new(HashMap::new());
    /// What [`follow`] shows of each value: where it set out from, where it is going, and when.
    static VALUES: RefCell<HashMap<String, (f32, f32, Instant)>> = RefCell::new(HashMap::new());
    static FRAME: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Whether anything drawn this frame is still on its way in.
    static MOVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The launcher's render is starting: what [`appear`] or [`became`] ask from here on belongs to
/// this frame.
pub fn begin_frame() {
    FRAME.set(FRAME.get() + 1);
    MOVING.set(false);
}

/// The launcher's render is done: whatever no longer showed this frame comes in from the start
/// next time, and another frame is asked for while something is still moving. These are plain
/// styles worked out in the render, so they play inside `deferred` menus too (GPUI's own
/// animations froze on their first frame there).
pub fn end_frame(window: &mut gpui::Window) {
    let frame = FRAME.get();
    SHOWN.with_borrow_mut(|shown| shown.retain(|_, (_, seen)| *seen == frame));
    if MOVING.get() {
        window.request_animation_frame();
    }
}

/// How far `motion` has played at `now`, 0 to 1 (a spring a little past 1), since `since`, and
/// whether it is done.
fn progress(since: Instant, now: Instant, motion: tokens::Motion) -> (f32, bool) {
    let t = now.saturating_duration_since(since).as_secs_f32() / motion.secs();
    if t >= 1. {
        (1., true)
    } else {
        (motion.ease(t), false)
    }
}

/// How far `motion` has played, 0 to 1 (a spring a little past 1), since `since`; 1 once done.
fn played(since: Instant, motion: tokens::Motion) -> f32 {
    let (at, done) = progress(since, Instant::now(), motion);
    if !done {
        MOVING.set(true);
    }
    at
}

/// How far `key` has come in, 0 to 1 on `motion`, since the first frame it showed: call it on
/// every frame the thing shows (a menu, a dialog). A frame without it starts it over.
pub fn appear(key: &str, motion: tokens::Motion) -> f32 {
    let frame = FRAME.get();
    let now = Instant::now();
    // Under reduced motion it is there at once, and stays noted as in: motion coming back on
    // while it shows doesn't play it in again.
    let still = still();
    let since = SHOWN.with_borrow_mut(|shown| {
        let arrived = if still { ago(now, motion) } else { now };
        let seen = shown.entry(key.to_owned()).or_insert((arrived, frame));
        seen.1 = frame;
        seen.0
    });
    if still {
        return 1.;
    }
    played(since, motion)
}

/// A time `motion` has already played out by at `now`.
fn ago(now: Instant, motion: tokens::Motion) -> Instant {
    now.checked_sub(motion.duration()).unwrap_or(now)
}

/// How far `key` has come into its state `on`, 0 to 1 on `motion`, since it last changed. One
/// seen for the first time (a row scrolled into view) is already there.
pub fn became(key: &str, on: bool, motion: tokens::Motion) -> f32 {
    let still = still();
    let since = STATES.with_borrow_mut(|states| {
        let seen = states.entry(key.to_owned()).or_insert((on, None));
        if seen.0 != on {
            // Under reduced motion the change is noted as done, so motion coming back on
            // doesn't play it.
            *seen = (on, (!still).then(Instant::now));
        }
        seen.1
    });
    if still {
        return 1.;
    }
    since.map_or(1., |since| played(since, motion))
}

/// How far `key` is towards `on`, 0 (off) to 1 (on), eased over `motion`. A change partway
/// turns back from wherever it had got to, so a quick hover and leave eases back out of the
/// little it showed instead of jumping. One seen for the first time starts at 0, so something
/// shown on its first frame comes in. Call it on every frame the thing is drawn.
pub fn toward(key: &str, on: bool, motion: tokens::Motion) -> f32 {
    eased_toward(key, on, motion, false)
}

/// [`toward`] for a state that is simply there when first drawn (a switch already on, a row
/// scrolled into view): only a change from then on eases.
pub fn settle(key: &str, on: bool, motion: tokens::Motion) -> f32 {
    eased_toward(key, on, motion, true)
}

fn eased_toward(key: &str, on: bool, motion: tokens::Motion, there: bool) -> f32 {
    if still() {
        // Drawn where it ends, and noted there: motion coming back on starts from here.
        TOWARD.with_borrow_mut(|states| {
            let goal = if on { 1. } else { 0. };
            if on || there {
                states.insert(key.to_owned(), (on, goal, ago(Instant::now(), motion)));
            } else {
                states.remove(key);
            }
        });
        return if on { 1. } else { 0. };
    }
    let (value, moving) =
        TOWARD.with_borrow_mut(|states| toward_in(states, key, on, motion, there, Instant::now()));
    if moving {
        MOVING.set(true);
    }
    value
}

/// A state where it was going, and from where and when.
type Toward = (bool, f32, Instant);

/// [`toward`] and [`settle`] at `now` over `states`: the value, and whether it is still moving.
fn toward_in(
    states: &mut HashMap<String, Toward>,
    key: &str,
    on: bool,
    motion: tokens::Motion,
    there: bool,
    now: Instant,
) -> (f32, bool) {
    let goal = if on { 1. } else { 0. };
    let at = |(on, from, since): Toward| {
        let goal = if on { 1. } else { 0. };
        let (p, done) = progress(since, now, motion);
        (from + (goal - from) * p, done)
    };
    // At rest and off: nothing to keep (a long list's rows cost no entries). [`settle`] keeps
    // its off states, so turning on later eases instead of being taken as first drawn on.
    if !on && !there && !states.contains_key(key) {
        return (0., false);
    }
    let done = now.checked_sub(motion.duration()).unwrap_or(now);
    let first = if there {
        (on, goal, done)
    } else {
        (false, 0., done)
    };
    let seen = states.entry(key.to_owned()).or_insert(first);
    if seen.0 != on {
        *seen = (on, at(*seen).0, now);
    }
    let (value, settled) = at(*seen);
    if !on && settled && !there {
        states.remove(key);
        return (0., false);
    }
    (value, !settled)
}

/// Forgets what [`follow`] showed for `key`: the next value is shown as it is, as a new
/// operation's first (an install starts from its own fill, not the last one's).
pub fn forget(key: &str) {
    VALUES.with_borrow_mut(|values| values.remove(key));
}

/// `to`, eased over `motion` from wherever `key` was shown when it last changed, so a progress
/// fill glides between the fractions it is told rather than jumping. The first value is shown
/// as it is.
pub fn follow(key: &str, to: f32, motion: tokens::Motion) -> f32 {
    if still() {
        // Noted where it is, so motion coming back on glides on from here.
        let now = Instant::now();
        VALUES.with_borrow_mut(|values| values.insert(key.to_owned(), (to, to, ago(now, motion))));
        return to;
    }
    VALUES.with_borrow_mut(|values| {
        let now = Instant::now();
        let at =
            |(from, to, since): (f32, f32, Instant)| from + (to - from) * played(since, motion);
        let seen = values.entry(key.to_owned()).or_insert((
            to,
            to,
            now.checked_sub(motion.duration()).unwrap_or(now),
        ));
        if seen.1 != to {
            *seen = (at(*seen), to, now);
        }
        at(*seen)
    })
}

/// How long each later item of a list waits before it comes in ([`enter`]), and the most it waits.
const STAGGER_MS: u64 = 40;
const STAGGER_MAX: usize = 8;

/// `el` coming in as a new page does (a fade and a rise, [`PAGE`]), `order` items after the first
/// of its list, so a list or a column of cards cascades in. `key` names this entrance: it plays
/// once per key, so put what should replay it (the page switch count, the tab) in the key. Under
/// reduced motion it is simply there.
pub fn enter(key: impl Into<ElementId>, order: usize, el: Div) -> AnyElement {
    if still() {
        return el.relative().into_any_element();
    }
    let delay = STAGGER_MS * order.min(STAGGER_MAX) as u64;
    let total = PAGE.ms + delay;
    let start = delay as f32 / total as f32;
    let animation = Animation::new(std::time::Duration::from_millis(total)).with_easing(move |t| {
        if t <= start {
            0.
        } else {
            PAGE.ease((t - start) / (1. - start))
        }
    });
    el.relative()
        .with_animation(key, animation, |d, p| {
            d.opacity(p).top(px(PAGE_RISE * (1. - p)))
        })
        .into_any_element()
}

/// The current transition between a button's resting and pressed looks.
#[derive(Clone, Copy)]
pub(crate) struct PressState {
    down: bool,
    from: f32,
    pub(crate) changed: Instant,
}

impl PressState {
    /// Ignore repeated events, including a release for a button with no press.
    pub(crate) fn transition(
        previous: Option<Self>,
        down: bool,
        now: Instant,
        still: bool,
    ) -> Option<Self> {
        if previous.is_some_and(|state| state.down) == down {
            return None;
        }
        Some(Self {
            down,
            from: previous.map_or(0., |state| state.strength_at(now, still)),
            changed: now,
        })
    }

    fn target(self) -> f32 {
        if self.down {
            1.
        } else {
            0.
        }
    }

    pub(crate) fn is_animating(self, now: Instant) -> bool {
        self.from != self.target()
            && now.saturating_duration_since(self.changed) < tokens::QUICK.duration()
    }

    pub(crate) fn strength_at(self, now: Instant, still: bool) -> f32 {
        let target = self.target();
        if still || !self.is_animating(now) {
            return target;
        }
        let elapsed = now.saturating_duration_since(self.changed);
        let progress = elapsed.as_secs_f32() / tokens::QUICK.duration().as_secs_f32();
        self.from + (target - self.from) * tokens::QUICK.ease(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reduced_motion_draws_the_end_from_the_first_frame() {
        let still = eased_as(PAGE, true);
        assert_eq!((still.easing)(0.), 1.);
        let moving = eased_as(PAGE, false);
        assert_eq!((moving.easing)(0.), 0.);
        assert!(((moving.easing)(1.) - 1.).abs() < 1e-3);
    }

    #[test]
    fn a_release_without_a_press_does_not_start_an_animation() {
        let now = Instant::now();
        assert!(PressState::transition(None, false, now, false).is_none());
        let press = PressState::transition(None, true, now, false).unwrap();
        assert!(PressState::transition(Some(press), true, now, false).is_none());
        let release = PressState::transition(Some(press), false, now, false).unwrap();
        assert!(PressState::transition(Some(release), false, now, false).is_none());
    }

    #[test]
    fn a_button_press_reverses_from_its_current_strength() {
        let start = Instant::now();
        let quick = tokens::QUICK.duration();
        let press = PressState::transition(None, true, start, false).unwrap();
        assert_eq!(press.strength_at(start, false), 0.);
        assert_eq!(press.strength_at(start + quick, false), 1.);

        let release_at = start + Duration::from_millis(20);
        let releasing_from = press.strength_at(release_at, false);
        assert!(releasing_from > 0. && releasing_from < 1.);
        let release = PressState::transition(Some(press), false, release_at, false).unwrap();
        assert_eq!(release.strength_at(release_at, false), releasing_from);
        assert_eq!(release.strength_at(release_at + quick, false), 0.);

        let re_press_at = release_at + Duration::from_millis(40);
        let pressing_from = release.strength_at(re_press_at, false);
        assert!(pressing_from > 0. && pressing_from < releasing_from);
        let re_press = PressState::transition(Some(release), true, re_press_at, false).unwrap();
        assert_eq!(re_press.strength_at(re_press_at, false), pressing_from);
        assert_eq!(re_press.strength_at(re_press_at + quick, false), 1.);
    }

    #[test]
    fn a_button_paints_the_endpoint_immediately_under_reduced_motion() {
        let now = Instant::now();
        let press = PressState::transition(None, true, now, true).unwrap();
        assert_eq!(press.strength_at(now, true), 1.);
        let release = PressState::transition(Some(press), false, now, true).unwrap();
        assert_eq!(release.strength_at(now, true), 0.);
    }

    #[test]
    fn a_settled_switch_moves_only_after_it_changed() {
        let mut states = HashMap::new();
        let t0 = Instant::now();
        let at = |states: &mut HashMap<String, Toward>, key: &str, on: bool, ms: u64| {
            toward_in(states, key, on, PAGE, true, t0 + Duration::from_millis(ms)).0
        };
        // A list drawn on, on and off: each is already where it is.
        assert_eq!(at(&mut states, "a", true, 0), 1.);
        assert_eq!(at(&mut states, "b", true, 0), 1.);
        assert_eq!(at(&mut states, "c", false, 0), 0.);
        // The middle one turns off: it eases down, the others stay put.
        assert_eq!(at(&mut states, "b", false, 100), 1.);
        let partway = at(&mut states, "b", false, 100 + PAGE.ms / 2);
        assert!(partway > 0. && partway < 1., "{partway}");
        assert_eq!(at(&mut states, "a", true, 100 + PAGE.ms / 2), 1.);
        assert_eq!(at(&mut states, "c", false, 100 + PAGE.ms / 2), 0.);
        assert_eq!(at(&mut states, "b", false, 100 + PAGE.ms + 1), 0.);
    }

    #[test]
    fn a_switch_drawn_off_eases_when_turned_on() {
        let mut states = HashMap::new();
        let t0 = Instant::now();
        let at = |states: &mut HashMap<String, Toward>, on: bool, ms: u64| {
            toward_in(
                states,
                "switch",
                on,
                PAGE,
                true,
                t0 + Duration::from_millis(ms),
            )
            .0
        };
        assert_eq!(at(&mut states, false, 0), 0.);
        assert_eq!(at(&mut states, true, 10), 0., "it sets out from off");
        let partway = at(&mut states, true, 10 + PAGE.ms / 2);
        assert!(partway > 0. && partway < 1., "{partway}");
    }

    #[test]
    fn a_change_partway_turns_back_from_where_it_got() {
        let mut states = HashMap::new();
        let t0 = Instant::now();
        let at = |states: &mut HashMap<String, Toward>, on: bool, ms: u64| {
            toward_in(
                states,
                "hover",
                on,
                PAGE,
                false,
                t0 + Duration::from_millis(ms),
            )
            .0
        };
        assert_eq!(at(&mut states, true, 0), 0., "comes in from nothing");
        let got = at(&mut states, true, PAGE.ms / 3);
        assert!(got > 0. && got < 1., "{got}");
        // Left partway: it starts back from there, not from fully on.
        assert_eq!(at(&mut states, false, PAGE.ms / 3), got);
        let back = at(&mut states, false, PAGE.ms / 3 + PAGE.ms / 2);
        assert!(back < got && back > 0., "{back}");
        assert_eq!(at(&mut states, false, PAGE.ms / 3 + PAGE.ms + 1), 0.);
    }
}
