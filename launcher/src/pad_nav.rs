//! Moving the focus with a controller's D-pad (`gamepad.rs`), by where controls are on screen
//! rather than in Tab's order, and pressing what has it.
//!
//! Every control [`crate::keyboard`] makes reachable, and every text field, carries a [`Mark`]:
//! an empty element over it that, on a frame the D-pad asks for, writes down where the control
//! is, the part of it its scroll area shows, and a focus handle of its own that tells whether the
//! control has the focus (the focused element contains it). A move picks the nearest control
//! that way ([`pick`]) among those a pointer could reach there: a dialog's blocking backdrop
//! hides the page's controls under it. A control outside its list's view moves into it the way
//! the wheel scrolls it.
//!
//! The marks are read from a frame drawn whole, on the frame after the press: a frame drawn
//! again from the last one keeps places from before a scroll.

use gpui::{
    point, px, App, Bounds, Edges, Element, ElementId, FocusHandle, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, LayoutId,
    Length, MouseMoveEvent, Pixels, PlatformInput, Point, Position, ScrollDelta, ScrollEvent,
    ScrollSource, Style, TouchPhase, Window, WindowId,
};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// What a mark stands for.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    /// A control pressed with Enter.
    Control,
    /// The control the focus starts on when nothing has it: Play.
    Home,
}

/// An empty element over a control that tells the D-pad where it is (see the module's doc).
pub(crate) struct Mark {
    kind: Kind,
    /// A text field's own focus handle: the D-pad focuses it directly, and A on it opens Steam's
    /// keyboard on a Steam Deck.
    field: Option<FocusHandle>,
}

/// The mark of a control [`crate::keyboard`] makes reachable.
pub(crate) fn mark(kind: Kind) -> Mark {
    Mark { kind, field: None }
}

/// The mark of a text field whose box tracks `focus`.
pub(crate) fn field(focus: &FocusHandle) -> Mark {
    Mark {
        kind: Kind::Control,
        field: Some(focus.clone()),
    }
}

/// A mark as the frame drew it.
#[derive(Clone)]
struct Drawn {
    window: WindowId,
    kind: Kind,
    field: Option<FocusHandle>,
    mark: FocusHandle,
    hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    /// The part of the window its scroll areas and plates let it show in.
    clip: Bounds<Pixels>,
}

impl Drawn {
    /// The part of the control on screen, if any.
    fn visible(&self) -> Option<Bounds<Pixels>> {
        let v = self.bounds.intersect(&self.clip);
        (v.size.width > px(2.) && v.size.height > px(2.)).then_some(v)
    }

    /// Whether a pointer could reach the control: on screen, and not under a dialog's backdrop
    /// or anything else that blocks the pointer.
    fn reachable(&self, window: &Window) -> bool {
        self.visible()
            .is_some_and(|v| self.hitbox.is_hovered_at(v.center(), window))
    }
}

/// What a press waits a whole frame for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Want {
    Move(Dir),
    /// A: press the focused control, or focus Play when nothing has the focus.
    Activate,
}

thread_local! {
    /// The marks of the frame drawn for the press waiting, while one waits.
    static DRAWN: RefCell<Vec<Drawn>> = const { RefCell::new(Vec::new()) };
    /// Whether marks write themselves down: only on the frame a press waits for.
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    /// A press waits for its frame, and the one that came meanwhile (later ones replace it).
    static WAITING: Cell<bool> = const { Cell::new(false) };
    static QUEUED: Cell<Option<Want>> = const { Cell::new(None) };
    /// Where the focus was put last, the right stick's point.
    static FOCUS_AT: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

/// Asks for `want` on the next frame drawn whole.
pub(crate) fn ask(want: Want, window: &mut Window) {
    ask_with(want, true, window);
}

fn ask_with(want: Want, may_scroll: bool, window: &mut Window) {
    if WAITING.get() {
        QUEUED.set(Some(want));
        return;
    }
    WAITING.set(true);
    DRAWN.with_borrow_mut(Vec::clear);
    RECORDING.set(true);
    window.refresh();
    // Next-frame callbacks run before that frame is drawn: the second one runs after it.
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |window, cx| {
            RECORDING.set(false);
            let drawn = DRAWN.take();
            let id = window.window_handle().window_id();
            let drawn: Vec<Drawn> = drawn.into_iter().filter(|d| d.window == id).collect();
            let again = answer(want, may_scroll, &drawn, window, cx);
            WAITING.set(false);
            match (again, QUEUED.take()) {
                (_, Some(next)) => ask_with(next, true, window),
                (true, None) => ask_with(want, false, window),
                (false, None) => {}
            }
        });
    });
}

/// Does `want` with the marks a whole frame drew. True to ask once more after a scroll that
/// may bring the next control into the list.
fn answer(
    want: Want,
    may_scroll: bool,
    drawn: &[Drawn],
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let focused = window.focused(cx);
    let current = focused
        .as_ref()
        .and_then(|f| focused_mark(f, drawn, window));
    let Some(c) = current else {
        if let Some(home) = start(drawn, window) {
            focus(home, drawn, window, cx);
        }
        return false;
    };
    match want {
        Want::Activate => {
            if drawn[c].field.is_some() {
                steam_keyboard();
            } else {
                key("enter", window, cx);
            }
            false
        }
        Want::Move(dir) => {
            let here = &drawn[c];
            let here_reachable = here.reachable(window);
            let candidates: Vec<(usize, Bounds<Pixels>)> = (drawn.iter().enumerate())
                .filter(|&(i, d)| {
                    // In view, or out of view further along the same list (one in view that a
                    // pointer can't reach is under something).
                    i != c
                        && (d.reachable(window)
                            || (here_reachable && d.clip == here.clip && d.visible().is_none()))
                })
                .map(|(i, d)| (i, d.bounds))
                .collect();
            // The nearest that takes the focus: a disabled button doesn't.
            let ranked = pick(here.bounds, &candidates, dir);
            if ranked.iter().any(|&next| focus(next, drawn, window, cx)) {
                false
            } else if may_scroll && here.clip.size.height < window.viewport_size().height {
                // The list's end in view holds nothing further: scroll it on by most of a view,
                // and look again (a long list draws only the rows near its view).
                let by = match dir {
                    Dir::Up => point(px(0.), here.clip.size.height * 0.6),
                    Dir::Down => point(px(0.), -here.clip.size.height * 0.6),
                    Dir::Left => point(here.clip.size.width * 0.6, px(0.)),
                    Dir::Right => point(-here.clip.size.width * 0.6, px(0.)),
                };
                let at = here.visible().map_or(here.clip.center(), |v| v.center());
                wheel(at, by, window, cx);
                true
            } else {
                false
            }
        }
    }
}

/// The mark of the control that has the focus `f`: the field it is, or the one control it
/// contains (with any controls inside that one). None when `f` is a page or the window.
fn focused_mark(f: &FocusHandle, drawn: &[Drawn], window: &Window) -> Option<usize> {
    if let Some(i) = drawn.iter().position(|d| d.field.as_ref() == Some(f)) {
        return Some(i);
    }
    let inside: Vec<usize> = (0..drawn.len())
        .filter(|&i| f.contains(&drawn[i].mark, window))
        .collect();
    let outer = *inside.iter().max_by(|&&a, &&b| {
        area(drawn[a].bounds)
            .partial_cmp(&area(drawn[b].bounds))
            .unwrap_or(std::cmp::Ordering::Equal)
    })?;
    inside
        .iter()
        .all(|&i| nested(drawn[i].bounds, drawn[outer].bounds))
        .then_some(outer)
}

/// Where the focus starts: Play when it can be reached, else the reachable control nearest the
/// top left.
fn start(drawn: &[Drawn], window: &Window) -> Option<usize> {
    let reachable: Vec<usize> = (0..drawn.len())
        .filter(|&i| drawn[i].reachable(window))
        .collect();
    reachable
        .iter()
        .copied()
        .find(|&i| drawn[i].kind == Kind::Home)
        .or_else(|| {
            reachable.iter().copied().min_by(|&a, &b| {
                let (a, b) = (drawn[a].bounds.origin, drawn[b].bounds.origin);
                (a.y, a.x)
                    .partial_cmp(&(b.y, b.x))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        })
}

/// Focuses the control of mark `i` and scrolls it into its list's view. False when it can't
/// take the focus.
fn focus(i: usize, drawn: &[Drawn], window: &mut Window, cx: &mut App) -> bool {
    let target = &drawn[i];
    let focused = if let Some(field) = &target.field {
        window.focus(field, cx);
        true
    } else {
        focus_control(target, drawn, window, cx)
    };
    if focused {
        // The pointer follows: a row shows the buttons it shows under the pointer, and a tooltip
        // says what an icon does.
        let at = reveal(target, window, cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: window.modifiers(),
            }),
            cx,
        );
    }
    focused
}

/// Focuses the control `target` marks. GPUI keeps a control's focus handle to itself, so this
/// walks Tab's order for the handle that contains the mark and no control outside it, and puts
/// the focus back where it was when there is none.
fn focus_control(target: &Drawn, drawn: &[Drawn], window: &mut Window, cx: &mut App) -> bool {
    let before = window.focused(cx);
    let mut first: Option<FocusHandle> = None;
    // More than any page has, should Tab's order not come round.
    for _ in 0..2000 {
        window.focus_next(cx);
        let Some(h) = window.focused(cx) else {
            break;
        };
        if first.as_ref() == Some(&h) {
            break;
        }
        first.get_or_insert_with(|| h.clone());
        if h.contains(&target.mark, window)
            && drawn
                .iter()
                .all(|d| nested(d.bounds, target.bounds) || !h.contains(&d.mark, window))
        {
            return true;
        }
    }
    match before {
        Some(h) => window.focus(&h, cx),
        None => window.blur(cx),
    }
    false
}

/// Scrolls the control's list so all of it shows, with a little room, as the wheel would. The
/// control's middle after the scroll.
fn reveal(d: &Drawn, window: &mut Window, cx: &mut App) -> Point<Pixels> {
    let (b, clip) = (d.bounds, d.clip);
    let room = px(16.);
    let along = |lo: Pixels, hi: Pixels, view_lo: Pixels, view_hi: Pixels| {
        if lo < view_lo || hi - lo > view_hi - view_lo {
            // Above the view, or taller than it: its top at the view's top.
            view_lo + room - lo
        } else if hi > view_hi {
            view_hi - hi - room
        } else {
            px(0.)
        }
    };
    let by = point(
        along(b.left(), b.right(), clip.left(), clip.right()),
        along(b.top(), b.bottom(), clip.top(), clip.bottom()),
    );
    let at = point(
        b.center()
            .x
            .clamp(clip.left() + px(1.), clip.right() - px(1.)),
        b.center()
            .y
            .clamp(clip.top() + px(1.), clip.bottom() - px(1.)),
    );
    if by != Point::default() {
        wheel(at, by, window, cx);
    }
    let after = point(at.x + by.x, at.y + by.y);
    FOCUS_AT.set(Some(after));
    after
}

/// The right stick: scrolls the list under the focus (the window's middle before the D-pad put
/// it anywhere) by `by`, a frame's worth.
pub(crate) fn scroll(by: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let size = window.viewport_size();
    let at = FOCUS_AT
        .get()
        .unwrap_or(point(size.width / 2., size.height / 2.));
    wheel(at, by, window, cx);
}

/// A wheel turn of `by` pixels at `at`, as a trackpad's, with the pointer put back after it so
/// hovers stay where the mouse is (as `glide` does).
fn wheel(at: Point<Pixels>, by: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let pointer = window.mouse_position();
    let modifiers = window.modifiers();
    window.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(by),
            modifiers,
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }),
        cx,
    );
    if pointer != at {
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

/// A key pressed and let go, as the keyboard sends it: Enter presses the focused control, and
/// Escape goes back.
pub(crate) fn key(name: &'static str, window: &mut Window, cx: &mut App) {
    let Ok(keystroke) = Keystroke::parse(name) else {
        return;
    };
    window.dispatch_event(
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
}

/// A on a text field: Steam's keyboard on a Steam Deck under Steam, which types into the window
/// as a keyboard does (`steam://open/keyboard`, as the game opens it). Elsewhere there is a
/// keyboard to type with.
fn steam_keyboard() {
    // Steam's Game Mode session (SteamOS and the other gamescope sessions) names itself
    // `gamescope` in XDG_CURRENT_DESKTOP.
    let game_mode = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktops| {
        desktops
            .split(':')
            .any(|desktop| desktop.eq_ignore_ascii_case("gamescope"))
    });
    let deck = std::env::var("SteamDeck").is_ok_and(|v| v == "1") || game_mode;
    if deck {
        let _ = std::process::Command::new("xdg-open")
            .arg("steam://open/keyboard")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

fn area(b: Bounds<Pixels>) -> f32 {
    f32::from(b.size.width) * f32::from(b.size.height)
}

/// Whether `inner` lies within `outer`.
fn nested(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left()
        && inner.right() <= outer.right()
        && inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
}

/// The control the D-pad moves to from `from` in `dir`, among `candidates` (an index and where
/// it is): the nearest one ahead, those level with `from` across the move first, so a list goes
/// row by row and a grid stays in its column. Right from a row goes to the first button inside
/// it, and Left from its first button back to the row. All those ahead, the nearest first.
fn pick(from: Bounds<Pixels>, candidates: &[(usize, Bounds<Pixels>)], dir: Dir) -> Vec<usize> {
    // Each box as its span along the move (ahead is larger) and across it.
    let spans = |b: Bounds<Pixels>| {
        let (l, r, t, bo) = (
            f32::from(b.left()),
            f32::from(b.right()),
            f32::from(b.top()),
            f32::from(b.bottom()),
        );
        match dir {
            Dir::Down => ((t, bo), (l, r)),
            Dir::Up => ((-bo, -t), (l, r)),
            Dir::Right => ((l, r), (t, bo)),
            Dir::Left => ((-r, -l), (t, bo)),
        }
    };
    let ((f0, f1), (fp0, fp1)) = spans(from);
    let mut ahead: Vec<(usize, f32)> = candidates
        .iter()
        .filter_map(|&(i, b)| {
            let (inside, around) = (nested(b, from), nested(from, b));
            let from_left = f32::from(b.left()) - f32::from(from.left());
            match (inside, around) {
                (true, true) => return None,
                (true, false) => {
                    return (dir == Dir::Right && from_left > 0.).then_some((i, from_left))
                }
                (false, true) => {
                    return (dir == Dir::Left && from_left < 0.).then_some((i, -from_left))
                }
                (false, false) => {}
            }
            let ((c0, c1), (cp0, cp1)) = spans(b);
            // Ahead: past the middle of `from`, and not mostly overlapping it along the move.
            let slack = 0.5 * (f1 - f0).min(c1 - c0);
            if c0 < f1 - slack || (c0 + c1) / 2. <= (f0 + f1) / 2. {
                return None;
            }
            let gap = (c0 - f1).max(0.);
            let across_gap = (cp0.max(fp0) - cp1.min(fp1)).max(0.);
            let across_centres = ((cp0 + cp1) / 2. - (fp0 + fp1) / 2.).abs();
            Some((i, gap + 3. * across_gap + 0.05 * across_centres))
        })
        .collect();
    ahead.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    ahead.into_iter().map(|(i, _)| i).collect()
}

impl IntoElement for Mark {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Mark {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // Over the whole control, out of its flow.
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(Length::Definite(px(0.).into())),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Nothing on the frames no press waits for.
        if !RECORDING.get() {
            return;
        }
        // Its own focus handle, on its own dispatch node under the control's: the control's
        // handle contains it. A new one each time is enough, as it is read on this frame only.
        let mark = cx.focus_handle();
        window.set_focus_handle(&mark, cx);
        // Behind nothing of the control's (it blocks nothing): only what is in front of the
        // control hides it.
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let drawn = Drawn {
            window: window.window_handle().window_id(),
            kind: self.kind,
            field: self.field.clone(),
            mark,
            hitbox,
            bounds,
            clip: window.content_mask().bounds,
        };
        DRAWN.with_borrow_mut(|d| d.push(drawn));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn the_d_pad_moves_to_the_nearest_control_that_way() {
        // A top bar of three tabs; under it a list of two rows on the left and Play on the
        // right, level with the first row; at the bottom a wide button.
        let tabs = [
            rect(0., 0., 80., 30.),
            rect(90., 0., 80., 30.),
            rect(180., 0., 80., 30.),
        ];
        let rows = [rect(0., 50., 160., 40.), rect(0., 100., 160., 40.)];
        let play = rect(200., 50., 120., 50.);
        let wide = rect(0., 160., 320., 40.);
        let all: Vec<(usize, Bounds<Pixels>)> =
            [tabs[0], tabs[1], tabs[2], rows[0], rows[1], play, wide]
                .into_iter()
                .enumerate()
                .collect();
        let from = |b: Bounds<Pixels>, dir| {
            let others: Vec<_> = all.iter().copied().filter(|&(_, o)| o != b).collect();
            pick(b, &others, dir).first().copied()
        };
        // Along the tab bar, and nothing past its end.
        assert_eq!(from(tabs[0], Dir::Right), Some(1));
        assert_eq!(from(tabs[2], Dir::Right), None);
        // Down a list row by row, not to Play beside it.
        assert_eq!(from(rows[0], Dir::Down), Some(4));
        assert_eq!(from(rows[0], Dir::Right), Some(5));
        // From Play, left goes to the row level with it; up to the tab above it.
        assert_eq!(from(play, Dir::Left), Some(3));
        assert_eq!(from(play, Dir::Up), Some(2));
        // The wide button is below everything, and up from it is the row above it.
        assert_eq!(from(play, Dir::Down), Some(6));
        assert_eq!(from(wide, Dir::Up), Some(4));
        assert_eq!(from(wide, Dir::Down), None);

        // A row with two buttons at its right end, and a row under it.
        let row = rect(0., 0., 400., 50.);
        let (join, more) = (rect(300., 10., 50., 30.), rect(355., 10., 30., 30.));
        let next = rect(0., 60., 400., 50.);
        let all = [(0, row), (1, join), (2, more), (3, next)];
        let from = |b: Bounds<Pixels>, dir| {
            let others: Vec<_> = all.iter().copied().filter(|&(_, o)| o != b).collect();
            pick(b, &others, dir).first().copied()
        };
        // Into the row's buttons and along them, back out to the row, and down from the row.
        assert_eq!(from(row, Dir::Right), Some(1));
        assert_eq!(from(join, Dir::Right), Some(2));
        assert_eq!(from(more, Dir::Left), Some(1));
        assert_eq!(from(join, Dir::Left), Some(0));
        assert_eq!(from(row, Dir::Down), Some(3));
    }
}
