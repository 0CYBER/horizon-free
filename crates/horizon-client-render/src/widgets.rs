//! The labelled widgets and focus targets drawn in the last frame, for the
//! control socket: a script clicks a button by its label (`horizon-ctl
//! click-button Respawn`) or any widget by its id in [`tree`] (`horizon-ctl
//! click done`), whatever screen drew it. Also the mouse cursor the widget
//! under the mouse asks for.
use crate::gamepad::ScrollArea;
use std::cell::{Cell, RefCell};

/// The mouse cursor a frame's widgets asked for (`CursorTypes`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    PointingHand,
    /// `CursorTypes.IBEAM`: over a text field that takes input.
    Ibeam,
    NotAllowed,
    /// `CursorTypes.RESIZE_NS`: a scroller held vertically (`MerchantScreen`).
    ResizeNs,
    /// `CursorTypes.RESIZE_EW`: a slider held horizontally.
    ResizeEw,
    /// `CursorTypes.RESIZE_ALL`: only mods ask for it.
    ResizeAll,
    /// `CursorTypes.CROSSHAIR`: only mods ask for it.
    Crosshair,
}

thread_local! {
    /// `GuiGraphicsExtractor.requestCursor`: the last request since [`take_cursor`].
    static CURSOR: Cell<Cursor> = const { Cell::new(Cursor::Arrow) };
}

/// `GuiGraphicsExtractor.requestCursor`: the last request of a frame wins.
pub fn request_cursor(cursor: Cursor) {
    CURSOR.set(cursor);
}

/// `AbstractWidget.handleCursor`: a hovered widget asks for the pointing
/// hand, or for not-allowed when it is inactive.
pub fn widget_cursor(hovered: bool, active: bool) {
    if hovered {
        request_cursor(if active {
            Cursor::PointingHand
        } else {
            Cursor::NotAllowed
        });
    }
}
/// `AbstractSliderButton.handleCursor`: a dragged slider resizes, a hovered
/// one points, and an inactive one is not allowed.
pub fn slider_cursor(hovered: bool, active: bool, dragging: bool) {
    if hovered {
        request_cursor(if !active {
            Cursor::NotAllowed
        } else if dragging {
            Cursor::ResizeEw
        } else {
            Cursor::PointingHand
        });
    }
}

/// `EditBox.handleCursor`: a hovered text field shows the I-beam, or the
/// forbidden sign when it takes no input.
pub fn text_cursor(hovered: bool, editable: bool) {
    if hovered {
        request_cursor(if editable {
            Cursor::Ibeam
        } else {
            Cursor::NotAllowed
        });
    }
}

/// The cursor the frame has asked for so far.
pub fn requested_cursor() -> Cursor {
    CURSOR.get()
}

/// The cursor the frame asked for, and back to the arrow for the next one
/// (the window shows the arrow unless a widget asks).
pub fn take_cursor() -> Cursor {
    CURSOR.replace(Cursor::Arrow)
}

/// A slider's position one step on: a step of its own, or a pixel of its `width` wide track.
pub fn slider_step(pos: f32, steps: Option<u32>, width: f32, forward: bool) -> f32 {
    if let Some(steps) = steps {
        let steps = steps as f32;
        let current = (pos * steps).round();
        let next = if forward {
            current + 1.0
        } else {
            current - 1.0
        };
        (next / steps).clamp(0.0, 1.0)
    } else {
        let delta = 1.0 / (width - 8.0).max(1.0);
        if forward {
            (pos + delta).min(1.0)
        } else {
            (pos - delta).max(0.0)
        }
    }
}

/// A labelled widget in GUI pixels (the coordinates screens take input in).
#[derive(Clone, Debug)]
pub struct Widget {
    /// The screen's registered control id, independent of the drawn label.
    pub id: Option<&'static str>,
    /// Retained identity, when the drawer owns a widget group.
    pub control: Option<ControlTag>,
    /// Keyboard focus reported directly by the drawer.
    pub focused: bool,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub enabled: bool,
    /// Buttons for [`record`]; sliders and tabs carry their labels too.
    pub kind: Kind,
}

/// Additional facts known to a retained drawer, alongside the normal registration, so
/// clipping, covering a frame and changing split-screen players affect both identically.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlTag {
    pub key: u64,
    pub kind: mod_api::ScreenControlKind,
    /// Portion of the widget available for presentation after the drawer's clip is gone.
    pub visible: [f32; 4],
    /// A partial control whose centre is clipped still participates in snapshots.
    pub snapshot_only: bool,
}

/// What a controller does with a focus target (docs/controllers.md, "Focus
/// navigation").
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Clicked with A (buttons, icon buttons, keys).
    Button,
    /// Left and right move the value instead of focus; A does nothing (a
    /// click would jump the handle to the middle). `value` is 0..1 as drawn;
    /// `track` is where a click sets 0 and the width a click spans to 1.
    Slider { value: f32, track: [f32; 2] },
    /// A text field: A focuses it and opens an on-screen keyboard.
    Field,
    /// A list row (worlds, servers, packs, languages): A selects it.
    Row,
    /// An inventory slot: A/X/Y click, right click and quick-move it.
    Slot,
    /// A tab (`true` is the selected one): the bumpers step through them.
    Tab(bool),
}

/// A focus target: a rectangle in GUI pixels and what it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub rect: [f32; 4],
    pub kind: Kind,
}
impl Target {
    pub fn center(&self) -> (f32, f32) {
        let [x, y, w, h] = self.rect;
        (x + w / 2.0, y + h / 2.0)
    }
}

// Only the snapshot needs the drawer's keyboard focus bit. Controller target consumers
// continue to use the public geometry and interaction kind.
type TargetFrames = (Vec<(Target, bool)>, Vec<(Target, bool)>, u64);

thread_local! {
    /// Buttons drawn since the last `end_frame`, and the last frame's.
    static WIDGETS: RefCell<(Vec<Widget>, Vec<Widget>, u64)> = const { RefCell::new((Vec::new(), Vec::new(), 0)) };
    /// Every interactive rectangle (sliders, fields, list rows, the
    /// on-screen keyboard's keys), labelled or not: where a controller can move focus. Drawn since
    /// `end_frame`, the last frame's, and how many frames rotated.
    static TARGETS: RefCell<TargetFrames> = const { RefCell::new((Vec::new(), Vec::new(), 0)) };
    /// The buttons drawn since the last `end_frame` that declared their job, and the last frame's.
    static ACTIONS: RefCell<(Vec<DeclaredAction>, Vec<DeclaredAction>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    /// The pad drives, so declared buttons show their glyph (labels leave it room).
    static ACTION_GLYPHS: Cell<bool> = const { Cell::new(false) };
    /// The screen the buttons in `ACTIONS` were declared on, the same two frames.
    static ACTION_SCREENS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    /// The lists drawn with a scrollbar since `end_frame`, and the last frame's.
    static SCROLL_AREAS: RefCell<(Vec<ScrollArea>, Vec<ScrollArea>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    /// The steps screens declared since `end_frame` ([`focus_link`]), and the last frame's.
    static FOCUS_LINKS: RefCell<(Vec<FocusLink>, Vec<FocusLink>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    /// The targets whose value left and right step ([`steps_value`]) since `end_frame`, and the
    /// last frame's.
    static STEPPERS: RefCell<(Vec<[f32; 4]>, Vec<[f32; 4]>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    /// The targets whose focus outline is drawn around a rectangle of its own ([`outlined_by`]),
    /// as (target, outline), since `end_frame`, and the last frame's.
    static OUTLINES: RefCell<(Vec<[[f32; 4]; 2]>, Vec<[[f32; 4]; 2]>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Splitscreen: one player's buttons and focus targets, kept aside while another player's game
/// runs on this thread ([`take`] and [`put`] around each turn).
#[derive(Default)]
pub struct Saved(
    (Vec<Widget>, Vec<Widget>, u64),
    TargetFrames,
    (Vec<DeclaredAction>, Vec<DeclaredAction>),
    bool,
    (u64, u64),
    (Vec<ScrollArea>, Vec<ScrollArea>),
    (Vec<FocusLink>, Vec<FocusLink>),
    (Vec<[f32; 4]>, Vec<[f32; 4]>),
    (Vec<[[f32; 4]; 2]>, Vec<[[f32; 4]; 2]>),
);

/// This thread's buttons and targets, leaving none.
pub fn take() -> Saved {
    Saved(
        WIDGETS.take(),
        TARGETS.take(),
        ACTIONS.take(),
        ACTION_GLYPHS.take(),
        ACTION_SCREENS.take(),
        SCROLL_AREAS.take(),
        FOCUS_LINKS.take(),
        STEPPERS.take(),
        OUTLINES.take(),
    )
}

/// Bring back what [`take`] kept.
pub fn put(saved: Saved) {
    WIDGETS.set(saved.0);
    TARGETS.set(saved.1);
    SCROLL_AREAS.set(saved.5);
    FOCUS_LINKS.set(saved.6);
    STEPPERS.set(saved.7);
    OUTLINES.set(saved.8);
    ACTIONS.set(saved.2);
    ACTION_GLYPHS.set(saved.3);
    ACTION_SCREENS.set(saved.4);
}

/// A button's job on its screen. A screen declares it ([`crate::ui::action_button`]) and the
/// controller's button, its glyph and its place on every pad follow (docs/controllers.md,
/// "Adding a screen").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Leaves the screen, keeping what was set.
    Done,
    /// Goes back one screen.
    Back,
    /// Leaves the screen, dropping what was set.
    Cancel,
    /// Applies what was set and stays or leaves as the screen does.
    Apply,
    /// Opens the options.
    Options,
    /// Leaves the game or the world: the pad moves the focus here, and A confirms.
    Exit,
}

/// A button that declared its job, as last drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeclaredAction {
    pub action: Action,
    pub rect: [f32; 4],
    pub enabled: bool,
}

/// `rect` is the button doing `action` on this screen; see [`crate::ui::action_button`], for a
/// screen that draws its buttons itself.
pub fn declare_action(action: Action, rect: [f32; 4], enabled: bool) {
    ACTIONS.with_borrow_mut(|(current, _)| {
        if current.len() < 16 {
            current.push(DeclaredAction {
                action,
                rect,
                enabled,
            });
        }
    });
}

/// The buttons of the last drawn frame that declared their job, if it drew `screen`: until the
/// screen just opened is drawn, the one it replaced can't be pressed.
pub fn last_actions(screen: u64) -> Vec<DeclaredAction> {
    if ACTION_SCREENS.get().1 != screen {
        return Vec::new();
    }
    ACTIONS.with_borrow(|(_, last)| last.clone())
}

/// The frame being drawn shows `screen` (the controller's own key for it).
pub fn set_action_screen(screen: u64) {
    ACTION_SCREENS.set((screen, ACTION_SCREENS.get().1));
}

/// Whether declared buttons are showing their glyph: only while the pad drives.
pub fn set_action_glyphs(on: bool) {
    ACTION_GLYPHS.set(on);
}

/// How much of a declared button's left the glyph takes from its label: a face button's, the only
/// kind declared buttons show, and no family's is wider than its art. The registered glyph
/// provider answers how wide that is.
pub fn action_glyph_room() -> f32 {
    if ACTION_GLYPHS.get() {
        crate::pad_glyph::face_width() + 3.0
    } else {
        0.0
    }
}

/// An interactive rectangle (GUI pixels) a controller can focus and click.
pub fn target(rect: [f32; 4]) {
    target_as(rect, Kind::Button);
}

const MAX_FOCUS_TARGETS: usize = 1024;

/// An interactive rectangle of a given kind.
pub fn target_as(rect: [f32; 4], kind: Kind) {
    target_with_focus(rect, kind, false);
}

pub(crate) fn target_with_focus(rect: [f32; 4], kind: Kind, focused: bool) {
    if !rect.iter().all(|v| v.is_finite()) || rect[2] <= 0.0 || rect[3] <= 0.0 {
        return;
    }
    TARGETS.with_borrow_mut(|(current, _, _)| {
        if current.len() < MAX_FOCUS_TARGETS {
            current.push((Target { rect, kind }, focused));
        }
    });
}

/// How many targets the frame has so far, for [`clip_targets`].
pub fn targets_mark() -> usize {
    TARGETS.with_borrow(|(current, _, _)| current.len())
}

/// Drop the targets registered since `mark` that aren't inside `y0..y1`
/// (GUI pixels): rows a scrolling list clipped away.
pub fn clip_targets(mark: usize, y0: f32, y1: f32) {
    TARGETS.with_borrow_mut(|(current, _, _)| {
        let mut i = mark.min(current.len());
        while i < current.len() {
            let [_, y, _, h] = current[i].0.rect;
            if y < y0 - 0.5 || y + h > y1 + 0.5 {
                current.remove(i);
            } else {
                i += 1;
            }
        }
    });
}

/// How many labelled widgets and targets the frame has so far, for [`clip_frame`].
pub fn frame_mark() -> (usize, usize) {
    let labelled = WIDGETS.with_borrow(|(current, _, _)| current.len());
    (labelled, targets_mark())
}

/// Drop the labelled widgets and targets since `mark` whose middle isn't in `y0..y1` (GUI pixels):
/// what a scrolling body clipped away, where a press wouldn't land.
pub fn clip_frame((labelled, targets): (usize, usize), y0: f32, y1: f32) {
    let shown = |y: f32, h: f32| (y0..y1).contains(&(y + h / 2.0));
    WIDGETS.with_borrow_mut(|(current, _, _)| {
        let mut at = 0;
        current.retain(|w| {
            at += 1;
            at <= labelled || shown(w.y, w.h)
        });
    });
    TARGETS.with_borrow_mut(|(current, _, _)| {
        let mut at = 0;
        current.retain(|(t, _)| {
            at += 1;
            at <= targets || shown(t.rect[1], t.rect[3])
        });
    });
}

/// A prompt comes up over what the frame drew so far: what it covers can't be reached, by the
/// pointer or a controller, so its widgets, targets, declared buttons and lists go.
pub fn cover_frame() {
    WIDGETS.with_borrow_mut(|(current, _, _)| current.clear());
    TARGETS.with_borrow_mut(|(current, _, _)| current.clear());
    ACTIONS.with_borrow_mut(|(current, _)| current.clear());
    SCROLL_AREAS.with_borrow_mut(|(current, _)| current.clear());
    FOCUS_LINKS.with_borrow_mut(|(current, _)| current.clear());
    STEPPERS.with_borrow_mut(|(current, _)| current.clear());
    OUTLINES.with_borrow_mut(|(current, _)| current.clear());
}

/// This frame drew a list with something to scroll, in `rect`, scrolled `amount`
/// of `max`: a focus step goes through its hidden rows before it leaves
/// (`gamepad::list_step`).
pub fn scroll_area(rect: [f32; 4], amount: f32, max: f32) {
    let _ = try_scroll_area(rect, amount, max);
}

/// Register a list within the same per-frame limit as focus targets.
pub fn try_scroll_area(rect: [f32; 4], amount: f32, max: f32) -> bool {
    let area = ScrollArea {
        rect,
        amount,
        up: amount > 0.5,
        down: amount < max - 0.5,
    };
    SCROLL_AREAS.with_borrow_mut(|(current, _)| {
        if current.len() >= MAX_FOCUS_TARGETS {
            return false;
        }
        current.push(area);
        true
    })
}

/// The lists the last drawn frame could scroll.
pub fn last_scroll_areas() -> Vec<ScrollArea> {
    SCROLL_AREAS.with_borrow(|(_, last)| last.clone())
}

/// A point the open screen's list scrolls under: `at` when it is over one, else
/// the same column at the list's middle. For the right stick, which scrolls the
/// list wherever the hidden pointer is.
pub fn over_scroll_area(at: (f32, f32)) -> (f32, f32) {
    SCROLL_AREAS.with_borrow(|(_, last)| {
        let over = |a: &ScrollArea| (a.rect[1]..a.rect[1] + a.rect[3]).contains(&at.1);
        match last.first() {
            Some(area) if !last.iter().any(over) => (at.0, area.rect[1] + area.rect[3] / 2.0),
            _ => at,
        }
    })
}

/// A step the arrows and the D-pad take that the rectangles don't show: `down` (else up) from
/// a focus whose middle is in `from`, to the target at `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FocusLink {
    pub from: [f32; 4],
    pub down: bool,
    pub to: [f32; 4],
}

/// Down (or up) from what is in `from` goes to `to`: a screen whose layout puts the next control
/// off to one side, where vanilla's step would pass it by (the settings shell's search field over
/// its list, on a screen with no page list).
pub fn focus_link(from: [f32; 4], down: bool, to: [f32; 4]) {
    FOCUS_LINKS.with_borrow_mut(|(current, _)| current.push(FocusLink { from, down, to }));
}

/// Where the last drawn frame said a step `down` (else up) from `focus` goes, if it said.
pub fn linked_step(focus: [f32; 4], down: bool) -> Option<[f32; 4]> {
    let [x, y, w, h] = focus;
    let middle = (x + w / 2.0, y + h / 2.0);
    FOCUS_LINKS.with_borrow(|(_, last)| {
        last.iter()
            .find(|l| {
                let [lx, ly, lw, lh] = l.from;
                l.down == down
                    && (lx..lx + lw).contains(&middle.0)
                    && (ly..ly + lh).contains(&middle.1)
            })
            .map(|l| l.to)
    })
}

/// Left and right on the target at `rect` step its value, back and on, rather than move the focus
/// (the settings shell's choices, whose `<` `>` say so): Right as a press, Left as a Shift press.
pub fn steps_value(rect: [f32; 4]) {
    STEPPERS.with_borrow_mut(|(current, _)| current.push(rect));
}

/// Whether the last drawn frame said left and right step the value of the target at `focus`.
pub fn last_steps_value(focus: [f32; 4]) -> bool {
    let same = |rect: &[f32; 4]| rect.iter().zip(focus).all(|(a, b)| (a - b).abs() < 0.5);
    STEPPERS.with_borrow(|(_, last)| last.iter().any(same))
}

/// The focus outline of the target at `rect` goes around `outline`, not on `rect`'s own edge: a
/// run of chat text, whose outline keeps a pixel clear of the text while the run's rectangle only
/// touches its neighbours' (focus steps over rectangles that overlap no one).
pub fn outlined_by(rect: [f32; 4], outline: [f32; 4]) {
    OUTLINES.with_borrow_mut(|(current, _)| current.push([rect, outline]));
}

/// Where the last drawn frame outlines the target at `focus`: its own rectangle unless
/// [`outlined_by`] said otherwise.
pub fn last_outline(focus: [f32; 4]) -> [f32; 4] {
    let same = |rect: &[f32; 4]| rect.iter().zip(focus).all(|(a, b)| (a - b).abs() < 0.5);
    OUTLINES.with_borrow(|(_, last)| {
        last.iter()
            .find(|[rect, _]| same(rect))
            .map_or(focus, |[_, outline]| *outline)
    })
}

/// The focus targets of the last drawn frame.
pub fn last_targets() -> Vec<Target> {
    TARGETS.with_borrow(|(_, last, _)| last.iter().map(|(t, _)| *t).collect())
}

/// Counts drawn frames: focus waits for a new one after scrolling a list.
pub fn generation() -> u64 {
    TARGETS.with_borrow(|(_, _, generation)| *generation)
}

/// Called by the button drawers.
pub fn record(label: &str, rect: [f32; 4], enabled: bool) {
    record_as(label, rect, enabled, Kind::Button);
}

/// The label of a widget of another kind (a slider's "FOV: 70", a tab).
pub fn record_as(label: &str, rect: [f32; 4], enabled: bool, kind: Kind) {
    record_with_id(None, label, rect, enabled, kind);
}

/// Register a control with an optional agent-facing id. The id must be
/// unique on its screen; omit it for data such as a player-named world.
pub fn record_with_id(
    id: Option<&'static str>,
    label: &str,
    rect: [f32; 4],
    enabled: bool,
    kind: Kind,
) {
    record_focused(id, label, rect, enabled, kind, false);
}

pub(crate) fn record_focused(
    id: Option<&'static str>,
    label: &str,
    [x, y, w, h]: [f32; 4],
    enabled: bool,
    kind: Kind,
    focused: bool,
) {
    let label = label.trim();
    if label.is_empty() {
        return;
    }
    WIDGETS.with_borrow_mut(|(current, _, _)| {
        if current.len() < 512 {
            current.push(Widget {
                id,
                control: None,
                focused,
                label: label.to_owned(),
                x,
                y,
                w,
                h,
                enabled,
                kind,
            });
        }
    });
}

/// Attach retained state to the widget drawn since `mark`. A field or image button may
/// only have registered a focus target, in which case give it a labelled entry too.
/// Never change a target that predates the caller's draw.
pub fn tag_control(
    mark: (usize, usize),
    [x, y, w, h]: [f32; 4],
    label: &str,
    kind: Kind,
    enabled: bool,
    focused: bool,
    tag: ControlTag,
) {
    if !enabled {
        TARGETS.with_borrow_mut(|(current, _, _)| current.truncate(mark.1));
    }
    WIDGETS.with_borrow_mut(|(current, _, _)| {
        if let Some(widget) = current.get_mut(mark.0) {
            widget.control = Some(tag);
            widget.focused = focused;
        } else if current.len() < 512 {
            current.push(Widget {
                id: None,
                control: Some(tag),
                focused,
                label: label.to_owned(),
                x,
                y,
                w,
                h,
                enabled,
                kind,
            });
        }
    });
}

/// A scissored-out control must not narrate or receive focus even when paint is clipped.
pub fn discard_control(mark: (usize, usize), narration: usize) {
    clip_frame(mark, 0.0, 0.0);
    if narrating() {
        NARRATION.with_borrow_mut(|(current, _)| current.items.truncate(narration));
    }
}

#[cfg(test)]
mod cursor_tests;

fn publish<T>(current: &mut Vec<T>, last: &mut Vec<T>) {
    std::mem::swap(current, last);
    current.clear();
}

/// Once per event loop turn with the count of rendered frames: when a new
/// frame was drawn since the last call, its buttons become the last frame's.
pub fn end_frame(frames: u64) {
    WIDGETS.with_borrow_mut(|(current, last, seen)| {
        if *seen != frames {
            *seen = frames;
            // A controller clicks the centre of a button. Keep centre-clipped tags only
            // until the render hook has inspected their visible portion.
            current.retain(|w| w.control.is_none_or(|tag| !tag.snapshot_only));
            publish(current, last);
            TARGETS.with_borrow_mut(|(current, last, generation)| {
                publish(current, last);
                *generation += 1;
            });
            ACTIONS.with_borrow_mut(|(current, last)| {
                publish(current, last);
            });
            ACTION_SCREENS.set((ACTION_SCREENS.get().0, ACTION_SCREENS.get().0));
            SCROLL_AREAS.with_borrow_mut(|(current, last)| {
                publish(current, last);
            });
            FOCUS_LINKS.with_borrow_mut(|(current, last)| {
                publish(current, last);
            });
            STEPPERS.with_borrow_mut(|(current, last)| {
                publish(current, last);
            });
            OUTLINES.with_borrow_mut(|(current, last)| {
                publish(current, last);
            });
            NARRATION.with_borrow_mut(|(current, last)| {
                *last = std::mem::replace(current, Narration::EMPTY);
            });
        }
    });
}

/// Project the last frame's labelled widgets and focus targets to owned input state.
/// The callback only reads geometry. Finish the scan before dispatching input.
pub fn with_last_focus<R>(read: impl FnOnce(&[Widget], &[(Target, bool)]) -> R) -> R {
    WIDGETS.with_borrow(|(_, widgets, _)| {
        TARGETS.with_borrow(|(_, targets, _)| read(widgets, targets))
    })
}

/// The buttons of the last drawn frame, top-most last.
pub fn last() -> Vec<Widget> {
    WIDGETS.with_borrow(|(_, last, _)| {
        last.iter()
            .filter(|w| w.kind == Kind::Button)
            .cloned()
            .collect()
    })
}

/// Every labelled widget of the last drawn frame, sliders and tabs included.
pub fn last_labelled() -> Vec<Widget> {
    WIDGETS.with_borrow(|(_, last, _)| last.clone())
}

// Screen narration: what a frame's screen and widgets would narrate
// (`Screen.updateNarrationState` and each `NarratableEntry`), recorded by the
// drawers as they draw, for horizon-client's `screen_narrator` to read once the
// frame is done. Nothing is recorded (nor built: the record calls take
// closures) unless the narrator asked for it with `set_narrating`.

pub use horizon_narrator::screen::ElementType;

/// The screen a frame drew, as `Screen` narrates it.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenInfo {
    /// Which screen this is: a new id is a new `Screen` (narrated as it
    /// opens), the same id a screen still open.
    pub id: String,
    /// `getNarrationMessage` (TITLE at depth 0): the title, or its
    /// override (`joinForNarration(title, message)` for confirm screens).
    /// Empty for `CommonComponents.EMPTY`, which is narrated all the same.
    pub title: String,
    /// `shouldNarrateNavigation`: "Use mouse cursor or Tab button to select
    /// element" when no widget is narrated.
    pub navigation: bool,
    /// `updateNarratedWidget` runs (screens that override
    /// `updateNarrationState`, the chat, don't).
    pub widgets: bool,
    /// The screen's own elements beyond its title, at their depth (an
    /// element of the title's kind and depth replaces it, as
    /// `LevelLoadingScreen`'s progress does).
    pub extra: Vec<(ElementType, u32, Vec<String>)>,
    /// `getUsageNarration`, when the screen overrides it.
    pub usage: Option<String>,
    /// `triggerImmediateNarration(true)` every this many milliseconds
    /// (`LevelLoadingScreen`'s progress).
    pub repeat_ms: Option<u32>,
}

impl ScreenInfo {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            navigation: true,
            widgets: true,
            extra: Vec::new(),
            usage: None,
            repeat_ms: None,
        }
    }
    /// One more element of the screen's own.
    pub fn element(self, kind: ElementType, depth: u32, text: impl Into<String>) -> Self {
        self.lines(kind, depth, vec![text.into()])
    }
    /// One more element of several lines, read as sentences.
    pub fn lines(mut self, kind: ElementType, depth: u32, lines: Vec<String>) -> Self {
        self.extra.push((kind, depth, lines));
        self
    }
    pub fn without_widgets(mut self) -> Self {
        self.widgets = false;
        self
    }
    pub fn without_navigation(mut self) -> Self {
        self.navigation = false;
        self
    }
    pub fn usage(mut self, usage: impl Into<String>) -> Self {
        self.usage = Some(usage.into());
        self
    }
    pub fn repeat_every(mut self, ms: u32) -> Self {
        self.repeat_ms = Some(ms);
        self
    }
}

/// What a list narrates its rows as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    /// `ObjectSelectionList`: "Selected list row i out of n", the row's
    /// narration, and the selection's usage when focused.
    Object,
    /// `TabNavigationBar`: "Selected tab i out of n", "<title> tab", and
    /// the tab navigation's usage when focused.
    Tabs,
}

/// A row of an `ObjectSelectionList` (its `getNarration`) or a tab (its
/// title and `getTabExtraNarration`).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub index: usize,
    pub narration: String,
    pub hint: Option<String>,
}

impl Row {
    pub fn new(index: usize, narration: impl Into<String>) -> Self {
        Self {
            index,
            narration: narration.into(),
            hint: None,
        }
    }
}

/// A narratable widget's kind and what its narration reads.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// `Button`: "<message> button".
    Button { message: String, active: bool },
    /// A button whose `createNarrationMessage` is its own (TITLE as is), with
    /// a button's usage.
    Named { title: String, active: bool },
    /// A button that opens and closes a panel (`RecipeBookToggleButton`): its state after
    /// its message, and what a press does to the panel.
    Toggle { message: String, open: bool },
    /// `AbstractSliderButton`: "<message> slider".
    Slider { message: String, active: bool },
    /// `CycleButton`: "<message> button" and the value a click moves to.
    Cycle {
        message: String,
        next: String,
        active: bool,
    },
    /// A `CycleButton` with its own narration (`withCustomNarration`):
    /// `title` as is, and the value a click moves to.
    NamedCycle {
        title: String,
        next: String,
        active: bool,
    },
    /// `Checkbox`: "<message> button" and whether a click checks it.
    Checkbox {
        message: String,
        selected: bool,
        active: bool,
    },
    /// `EditBox`: "<message> edit box: <value>"; an inactive one (a box
    /// that can't be edited now) isn't narrated.
    EditBox {
        message: String,
        value: String,
        active: bool,
    },
    /// A text widget that narrates its message and nothing else
    /// (`FittingMultiLineTextWidget`, a list's `FocusableTextWidget` header).
    Text { message: String },
    /// `SlotWidget`: its `createNarrationTitle`, and its usage while it is
    /// focused and while it is hovered.
    Slot {
        title: String,
        usage: Option<[String; 2]>,
    },
    /// An `ObjectSelectionList` or a `TabNavigationBar`: `total` rows, the one
    /// under the mouse and the selected one.
    List {
        kind: ListKind,
        total: usize,
        hovered: Option<Row>,
        selected: Option<Row>,
    },
    /// A `ContainerObjectSelectionList` of `rows` rows (options, key binds):
    /// its rows' widgets are the narratables recorded with it as their
    /// parent. `hovered_row` is the row under the mouse. With `columns`, a
    /// `GroupNarration.grid`: each row is a cell, said by its column and row.
    ContainerList {
        rows: usize,
        hovered_row: Option<usize>,
        columns: Option<usize>,
    },
    /// `RecipeButton`: "Recipe for <item>".
    Recipe {
        item: String,
        more: bool,
        /// Its column and row (1-based) in the grid, when narrated.
        grid: Option<(usize, usize)>,
    },
    /// `RecipeBookComponent`: one narratable, HOVERED whenever `visible`
    /// (whatever the mouse and the focus), that narrates the widget
    /// `findNarratableWidget` picks among its own one level in, with no
    /// position of its own. Its widgets are the narratables recorded with it
    /// as their parent (row 0).
    Group { visible: bool },
}

/// A `NarratableEntry` as drawn this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Narratable {
    /// The widget's identity across frames (`lastNarratable`); 0 derives
    /// one from its kind and place. A list's children need stable keys.
    pub key: u64,
    /// GUI pixels.
    pub rect: [f32; 4],
    /// `isHovered`, as the drawer saw it; `None` tests the mouse against
    /// `rect`.
    pub hovered: Option<bool>,
    /// `isFocused` (a text field with the caret, a focused list).
    pub focused: bool,
    pub what: What,
    /// Its tooltip's narration (HINT); empty for none. Without one, the
    /// tooltip drawn this frame is the hovered widget's.
    pub hint: Option<String>,
    /// A row widget of a `ContainerList`: that list's key and the row.
    pub parent: Option<(u64, usize)>,
    /// `getTabOrderGroup`: narratables are numbered in this order, then in
    /// the order they were drawn.
    pub order: i32,
}

impl Narratable {
    pub fn new(what: What, rect: [f32; 4]) -> Self {
        Self {
            key: 0,
            rect,
            hovered: None,
            focused: false,
            what,
            hint: None,
            parent: None,
            order: 0,
        }
    }
    pub fn button(message: impl Into<String>, rect: [f32; 4], active: bool) -> Self {
        Self::new(
            What::Button {
                message: message.into(),
                active,
            },
            rect,
        )
    }
    pub fn slider(message: impl Into<String>, rect: [f32; 4], active: bool) -> Self {
        Self::new(
            What::Slider {
                message: message.into(),
                active,
            },
            rect,
        )
    }
    pub fn edit_box(message: impl Into<String>, value: impl Into<String>, rect: [f32; 4]) -> Self {
        Self::new(
            What::EditBox {
                message: message.into(),
                value: value.into(),
                active: true,
            },
            rect,
        )
    }
    /// A button narrated by its own `createNarrationMessage`.
    pub fn named(title: impl Into<String>, rect: [f32; 4], active: bool) -> Self {
        Self::new(
            What::Named {
                title: title.into(),
                active,
            },
            rect,
        )
    }
    /// A button that opens the panel it closes when `open`.
    pub fn toggle(message: impl Into<String>, rect: [f32; 4], open: bool) -> Self {
        Self::new(
            What::Toggle {
                message: message.into(),
                open,
            },
            rect,
        )
    }
    /// A `CycleButton` showing `message`; a click moves it to `next`.
    pub fn cycle(
        message: impl Into<String>,
        next: impl Into<String>,
        rect: [f32; 4],
        active: bool,
    ) -> Self {
        Self::new(
            What::Cycle {
                message: message.into(),
                next: next.into(),
                active,
            },
            rect,
        )
    }
    pub fn checkbox(
        message: impl Into<String>,
        selected: bool,
        rect: [f32; 4],
        active: bool,
    ) -> Self {
        Self::new(
            What::Checkbox {
                message: message.into(),
                selected,
                active,
            },
            rect,
        )
    }
    pub fn text(message: impl Into<String>, rect: [f32; 4]) -> Self {
        Self::new(
            What::Text {
                message: message.into(),
            },
            rect,
        )
    }
    /// An `ObjectSelectionList` (or tabs) of `total` rows over `rect`.
    pub fn list(
        kind: ListKind,
        total: usize,
        hovered: Option<Row>,
        selected: Option<Row>,
        rect: [f32; 4],
    ) -> Self {
        Self::new(
            What::List {
                kind,
                total,
                hovered,
                selected,
            },
            rect,
        )
    }
    /// A `ContainerObjectSelectionList` of `rows` rows over `rect`.
    pub fn container_list(rows: usize, hovered_row: Option<usize>, rect: [f32; 4]) -> Self {
        Self::new(
            What::ContainerList {
                rows,
                hovered_row,
                columns: None,
            },
            rect,
        )
    }
    /// A `ScrollableLayout` with `GroupNarration.grid(columns, ..)`: `count`
    /// widgets over `rect`, each recorded with [`Self::child_of`] its index.
    pub fn grid(columns: usize, count: usize, hovered: Option<usize>, rect: [f32; 4]) -> Self {
        Self::new(
            What::ContainerList {
                rows: count,
                hovered_row: hovered,
                columns: Some(columns),
            },
            rect,
        )
    }
    /// A `RecipeBookComponent`-like group over `rect`, narrated while
    /// `visible`; its widgets are recorded with [`Self::in_group`].
    pub fn group(visible: bool, rect: [f32; 4]) -> Self {
        Self::new(What::Group { visible }, rect)
    }
    /// `RecipeButton`: the recipe's result `item`, and whether it has more
    /// recipes than one.
    pub fn recipe(item: impl Into<String>, more: bool, rect: [f32; 4]) -> Self {
        Self::new(
            What::Recipe {
                item: item.into(),
                more,
                grid: None,
            },
            rect,
        )
    }
    /// The recipe's column and row (1-based) in its grid, for its narration.
    pub fn recipe_grid(mut self, column: usize, row: usize) -> Self {
        if let What::Recipe { grid, .. } = &mut self.what {
            *grid = Some((column, row));
        }
        self
    }
    pub fn key(mut self, key: u64) -> Self {
        self.key = key;
        self
    }
    pub fn hovered(mut self, hovered: bool) -> Self {
        self.hovered = Some(hovered);
        self
    }
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    /// No HINT, whatever tooltip the frame draws: the tooltip isn't the
    /// widget's (a list's row tooltip, drawn by the list).
    pub fn without_tooltip(self) -> Self {
        self.hint("")
    }
    /// A widget of row `row` of the `ContainerList` keyed `list`.
    pub fn child_of(mut self, list: u64, row: usize) -> Self {
        self.parent = Some((list, row));
        self
    }
    /// A widget of the [`What::Group`] keyed `group`.
    pub fn in_group(self, group: u64) -> Self {
        self.child_of(group, 0)
    }
    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }
    /// `isActive`: visible and active. Inactive buttons and sliders are left
    /// out of a screen's narratables.
    pub fn is_active(&self) -> bool {
        match &self.what {
            What::Button { active, .. }
            | What::Named { active, .. }
            | What::Slider { active, .. }
            | What::Cycle { active, .. }
            | What::NamedCycle { active, .. }
            | What::Checkbox { active, .. }
            | What::EditBox { active, .. } => *active,
            What::Text { .. }
            | What::Slot { .. }
            | What::List { .. }
            | What::ContainerList { .. }
            | What::Recipe { .. }
            | What::Toggle { .. }
            | What::Group { .. } => true,
        }
    }
    /// `key`, or one from the widget's kind and place (never 0).
    pub fn identity(&self) -> u64 {
        if self.key != 0 {
            return self.key;
        }
        let place = self.rect.map(|v| v.round() as i32);
        key_of(&(std::mem::discriminant(&self.what), place))
    }
}

/// A stable key for a widget from anything that names it (a list's name, an
/// option's id), never 0.
pub fn key_of(name: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish() | 1
}

/// `CommonComponents.joinForNarration`: the parts, ". " between them.
pub fn join_for_narration(parts: &[&str]) -> String {
    parts.join(". ")
}

/// A frame's narration records.
#[derive(Debug, Default)]
pub struct Narration {
    pub screen: Option<ScreenInfo>,
    pub items: Vec<Narratable>,
    /// The tooltip drawn this frame, its lines joined.
    pub tooltip: Option<String>,
}

impl Narration {
    const EMPTY: Narration = Narration {
        screen: None,
        items: Vec::new(),
        tooltip: None,
    };
}

thread_local! {
    /// The narrator wants the frames' narration (`Screen.shouldRunNarration`).
    static NARRATING: Cell<bool> = const { Cell::new(false) };
    /// Narration recorded since the last `end_frame`, and the last frame's.
    static NARRATION: RefCell<(Narration, Narration)> =
        const { RefCell::new((Narration::EMPTY, Narration::EMPTY)) };
    /// A screen asked for `triggerImmediateNarration(true)`.
    static NARRATE_NOW: Cell<bool> = const { Cell::new(false) };
    /// Where the narrator's focused widget was last drawn.
    static FOCUS: Cell<Option<[f32; 4]>> = const { Cell::new(None) };
}

/// The narrator tells the drawers where its focused widget is (a click's
/// or the controller's), so what only a hovered or focused widget narrates
/// (a cycle button's next value) is worked out for it alone.
pub fn set_narration_focus(rect: Option<[f32; 4]>) {
    FOCUS.set(rect);
}

/// Whether the widget at `rect` has the narrator's focus.
pub fn narration_focused(rect: [f32; 4]) -> bool {
    FOCUS
        .get()
        .is_some_and(|f| f.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5))
}

/// Whether the frames record their narration; the narrator switches it.
pub fn set_narrating(on: bool) {
    NARRATING.set(on);
    if !on {
        NARRATION.with_borrow_mut(|(current, _)| *current = Narration::EMPTY);
    }
}

pub fn narrating() -> bool {
    NARRATING.get()
}

/// The screen being drawn: what it narrates and which one it is. The
/// narratables recorded before it in the frame are dropped: the last screen
/// drawn (an overlay over the screen under it) is the one narrated. So are the
/// jobs declared before it: a popup's buried buttons can't be pressed.
pub fn begin_screen(info: impl FnOnce() -> ScreenInfo) {
    ACTIONS.with_borrow_mut(|(current, _)| current.clear());
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            current.screen = Some(info());
            current.items.clear();
            current.tooltip = None;
        });
    }
}

/// Changes the screen begun this frame, if one was.
pub fn screen_mut(f: impl FnOnce(&mut ScreenInfo)) {
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            if let Some(screen) = &mut current.screen {
                f(screen);
            }
        });
    }
}

/// A narratable widget of the screen begun this frame (nothing without one).
pub fn narratable(narratable: impl FnOnce() -> Narratable) {
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            if current.screen.is_some() && current.items.len() < 512 {
                current.items.push(narratable());
            }
        });
    }
}

/// Changes the narratable recorded last this frame (one a shared drawer
/// recorded: an edit box's message, a button's key or row).
pub fn last_narratable(f: impl FnOnce(&mut Narratable)) {
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            if let Some(last) = current.items.last_mut() {
                f(last);
            }
        });
    }
}

/// Changes the narratable recorded last this frame and moves it to `index`
/// among the screen's: a widget the screen adds before others it draws first.
pub fn last_narratable_at(index: usize, f: impl FnOnce(&mut Narratable)) {
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            if let Some(mut last) = current.items.pop() {
                f(&mut last);
                let index = index.min(current.items.len());
                current.items.insert(index, last);
            }
        });
    }
}

/// How many narratables the frame has so far, for [`move_narratables`].
pub fn narratables_mark() -> usize {
    if !NARRATING.get() {
        return 0;
    }
    NARRATION.with_borrow(|(current, _)| current.items.len())
}

/// Moves the narratables recorded since `mark` to `index`, in their order:
/// widgets a screen adds before others it draws first.
pub fn move_narratables(mark: usize, index: usize) {
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            let items = &mut current.items;
            let mark = mark.min(items.len());
            let index = index.min(mark);
            let moved = items.len() - mark;
            items[index..].rotate_right(moved);
        });
    }
}

/// Names the edit box recorded last, which a shared drawer recorded without
/// its `getMessage`.
pub fn name_last_edit_box(name: impl FnOnce() -> String) {
    last_narratable(|n| {
        if let What::EditBox { message, .. } = &mut n.what {
            *message = name();
        }
    });
}

/// The tooltip drawn this frame: the hovered widget's narration hint.
pub fn frame_tooltip(lines: &[crate::text::Text]) {
    if NARRATING.get() {
        NARRATION.with_borrow_mut(|(current, _)| {
            let text: Vec<String> = lines.iter().map(|l| l.plain()).collect();
            current.tooltip = Some(text.join(" "));
        });
    }
}

/// `triggerImmediateNarration(true)`: narrate what changed at once.
pub fn narrate_now() {
    if NARRATING.get() {
        NARRATE_NOW.set(true);
    }
}

/// Whether a screen asked to narrate at once since the last call.
pub fn take_narrate_now() -> bool {
    NARRATE_NOW.replace(false)
}

/// The last drawn frame's narration, taken (the narrator is its only reader).
pub fn take_last_narration() -> Narration {
    NARRATION.with_borrow_mut(|(_, last)| std::mem::replace(last, Narration::EMPTY))
}

#[cfg(test)]
mod narration_tests;

impl Kind {
    /// The kind's name in the control socket's `ui` reply.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Button => "button",
            Kind::Slider { .. } => "slider",
            Kind::Field => "field",
            Kind::Row => "row",
            Kind::Slot => "slot",
            Kind::Tab(_) => "tab",
        }
    }
}

/// A widget of the `ui` tree: a labelled widget and its focus target merged.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// The registered control id, or the label as a slug up to its `:`
    /// with `-2`, `-3` for repeats; `<kind>-<n>` for unlabelled targets.
    pub id: String,
    pub control: Option<ControlTag>,
    /// Keyboard focus reported directly by the drawer.
    pub focused: bool,
    pub kind: Kind,
    pub label: Option<String>,
    pub rect: [f32; 4],
    pub enabled: bool,
}

/// `Video Settings...` → `video-settings`, `FOV: 70` → `fov`.
pub fn slug(label: &str) -> String {
    let name = label.split(':').next().unwrap_or(label);
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// The same collection as the control socket, while the screen is still being drawn.
pub fn current_tree(size: [f32; 2], extra: &[Target]) -> Vec<Node> {
    WIDGETS.with_borrow(|(widgets, _, _)| {
        TARGETS.with_borrow(|(targets, _, _)| {
            tree_with_targets(
                widgets,
                targets
                    .iter()
                    .copied()
                    .chain(extra.iter().map(|t| (*t, false))),
                Some(size),
            )
        })
    })
}

/// The labelled widgets and the focus targets of a frame as one list with
/// ids: a target drawn at a labelled widget's rectangle is that widget
/// (its kind wins, a slider's value, unless the label says it's a tab:
/// Horizon's segments); other targets follow, unlabelled. With the GUI
/// size, what lies off screen (layout probes) is left out before naming.
pub fn tree(widgets: &[Widget], targets: &[Target], screen: Option<[f32; 2]>) -> Vec<Node> {
    tree_with_targets(widgets, targets.iter().map(|t| (*t, false)), screen)
}

fn tree_with_targets(
    widgets: &[Widget],
    targets: impl IntoIterator<Item = (Target, bool)>,
    screen: Option<[f32; 2]>,
) -> Vec<Node> {
    let same = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(p, q)| (p - q).abs() < 0.5);
    let mut nodes: Vec<Node> = widgets
        .iter()
        .map(|w| Node {
            id: w.id.unwrap_or_default().to_owned(),
            control: w.control,
            focused: w.focused,
            kind: w.kind,
            label: (!w.label.is_empty()).then(|| w.label.clone()),
            rect: [w.x, w.y, w.w, w.h],
            enabled: w.enabled,
        })
        .collect();
    for (t, focused) in targets {
        if let Some(node) = nodes.iter_mut().find(|n| same(n.rect, t.rect)) {
            node.focused |= focused;
            if !matches!(node.kind, Kind::Tab(_)) {
                node.kind = t.kind;
            }
        } else {
            nodes.push(Node {
                id: String::new(),
                control: None,
                focused,
                kind: t.kind,
                label: None,
                rect: t.rect,
                enabled: true,
            });
        }
    }
    if let Some([w, h]) = screen {
        nodes.retain(|n| {
            let [x, y, nw, nh] = n.control.map_or(n.rect, |tag| tag.visible);
            x >= -0.5 && y >= -0.5 && x + nw <= w + 0.5 && y + nh <= h + 0.5
        });
    }
    // A data-driven label (e.g. a world named "Create New World") must not
    // take a registered control's id even when that label was drawn first.
    let mut seen: std::collections::HashMap<String, usize> = nodes
        .iter()
        .filter(|node| !node.id.is_empty())
        .map(|node| (node.id.clone(), 1))
        .collect();
    for node in nodes.iter_mut().filter(|node| node.id.is_empty()) {
        let base = node
            .label
            .as_deref()
            .map(slug)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.kind.name().to_owned());
        let n = seen.entry(base.clone()).or_default();
        *n += 1;
        node.id = if node.label.is_none() {
            format!("{base}-{}", *n - 1)
        } else if *n > 1 {
            format!("{base}-{n}")
        } else {
            base
        };
    }
    nodes
}

/// The button `label` names: an exact match (case-insensitive), else the only
/// button whose label contains it. The top-most wins among equals.
pub fn find(widgets: &[Widget], label: &str) -> Result<Widget, String> {
    let want = label.trim().to_lowercase();
    if let Some(w) = widgets.iter().rfind(|w| w.label.to_lowercase() == want) {
        return Ok(w.clone());
    }
    let partial: Vec<&Widget> = widgets
        .iter()
        .filter(|w| w.label.to_lowercase().contains(&want))
        .collect();
    match partial.as_slice() {
        [w] => Ok((*w).clone()),
        [] => Err(format!(
            "no button labelled {label:?}; buttons: {:?}",
            widgets.iter().map(|w| w.label.as_str()).collect::<Vec<_>>()
        )),
        many => Err(format!(
            "{label:?} matches several buttons: {:?}",
            many.iter().map(|w| w.label.as_str()).collect::<Vec<_>>()
        )),
    }
}

#[cfg(test)]
mod tests;
