//! The glass look's controls ("Glass" in `docs/design-system.md`): the parts of the mockup's
//! `components/launcher/launcher-ui.tsx` and its shell (`launcher-app.tsx`), at its sizes. White
//! text and fills at a few opacities over [`glass`](crate::glass) plates; Geist throughout.
use crate::{
    a11y::A11yName, hover_fade, hover_is, keyboard, note_hover, theme::Theme, track_hover,
    track_press, Kind,
};
use gpui::{
    canvas, div, prelude::*, px, rgb, rgba, svg, AnimationExt, AnyElement, App, ClickEvent, Div,
    ElementId, FontWeight, Hsla, Pixels, SharedString, Stateful, Svg, TextRun, Window,
};
use horizon_launcher::effects::Effects;
use horizon_theme::glass::{fill, ink, radius, Glass};
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

thread_local! {
    /// Whether this frame's pages draw the glass look (the dark appearance).
    static ON: Cell<bool> = const { Cell::new(false) };
    /// The look's colours for the player's accent.
    static LOOK: Cell<Glass> = Cell::new(Glass::default_look());
    /// Whether the rows being built go in a Settings card ([`flat_rows`]).
    static FLAT: Cell<bool> = const { Cell::new(false) };
    /// The light appearance: the glass look's white ink and fills turn to [`INK`].
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    /// The player's flourishes ([`effects`]).
    static EFFECTS: Cell<Effects> = const { Cell::new(Effects::ALL) };
    /// How many [`hover_back`] layers this frame has built so far: the next one's name.
    static BACKS: Cell<usize> = const { Cell::new(0) };
    /// Whether the pointer is on each [`hover_back`] layer.
    static BACK_HOVER: RefCell<HashMap<SharedString, bool>> = RefCell::new(HashMap::new());
}

/// The light appearance's ink: the mockup's text on white (`#100a1f`), at the opacities the dark
/// look gives white.
const INK: u32 = horizon_theme::glass::ON_LIGHT;

/// Set as each frame's pages start being built: whether the appearance is light.
pub fn set_light(light: bool) {
    LIGHT.set(light);
}

/// Whether the light appearance is drawn.
pub fn light() -> bool {
    LIGHT.get()
}

/// A solid control's fill (`SOLID`'s white, the sliders' knob): white, or the ink in light.
pub fn paper() -> Hsla {
    if light() {
        color(INK)
    } else {
        gpui::white()
    }
}

/// Text on [`paper`].
pub fn on_paper() -> Hsla {
    if light() {
        gpui::white()
    } else {
        color(INK)
    }
}

/// The look's green (`--live`): darker in light, to read on white plates.
pub fn live() -> Hsla {
    color(if light() {
        0x15803d
    } else {
        horizon_theme::glass::LIVE
    })
}

/// The look's amber (`--warn`).
pub fn warn() -> Hsla {
    color(if light() {
        0xb45309
    } else {
        horizon_theme::glass::WARN
    })
}

/// The look's red (`--danger`).
pub fn danger() -> Hsla {
    color(if light() {
        0xdc2626
    } else {
        horizon_theme::glass::DANGER
    })
}

/// Builds `f`'s rows as the mockup's `SettingRow`s, for a Settings card: `index_row` and
/// `section_title` ask [`flat`].
pub fn flat_rows<R>(f: impl FnOnce() -> R) -> R {
    let was = FLAT.replace(true);
    let built = f();
    FLAT.set(was);
    built
}

/// Whether rows are being built for a Settings card.
pub fn flat() -> bool {
    FLAT.get()
}

/// A Settings row (`SettingRow`): the name in 15 px semibold, its note in 13 px on 1.5 at 60 %,
/// the control on the right, 40 px away; 16 px around, no fill. On a window too narrow for both,
/// the control wraps under the name (12 px below it), which keeps at least 240 px.
pub fn setting_row(
    title: impl IntoElement,
    note: Option<gpui::AnyElement>,
    control: Option<gpui::AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(40.))
        .gap_y(px(12.))
        .px(px(14.))
        .py(px(13.))
        .rounded(px(12.))
        .relative()
        .child(back_edge(12., 0.03))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(240.))
                .gap(px(4.))
                .child(
                    text(14.5, FontWeight::SEMIBOLD, ink::FULL)
                        .line_height(px(20.))
                        .child(title),
                )
                .children(note.map(|n| {
                    text(13., FontWeight::NORMAL, 0.6)
                        .line_height(px(19.5))
                        .max_w(px(560.))
                        .child(n)
                })),
        )
        .children(control.map(|c| div().flex().flex_none().items_center().gap(px(8.)).child(c)))
}

/// A stacked Settings row (`SettingRow stacked`): the name and note, the control under them at
/// full width.
pub fn setting_row_stacked(
    title: impl IntoElement,
    note: Option<gpui::AnyElement>,
    control: gpui::AnyElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .px(px(14.))
        .py(px(13.))
        .rounded(px(12.))
        .relative()
        .child(back_edge(12., 0.03))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    text(14.5, FontWeight::SEMIBOLD, ink::FULL)
                        .line_height(px(20.))
                        .child(title),
                )
                .children(note.map(|n| {
                    text(13., FontWeight::NORMAL, 0.6)
                        .line_height(px(19.5))
                        .max_w(px(580.))
                        .child(n)
                })),
        )
        .child(div().w_full().child(control))
}

/// Standard actions and settings controls. Toolbar pickers match their adjacent text field.
pub const CONTROL_HEIGHT: f32 = 38.;
pub const FIELD_HEIGHT: f32 = 44.;

pub(super) fn control_face() -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(14.))
        .rounded(px(radius::CONTROL))
        .font_family(horizon_theme::glass::FONT)
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::MEDIUM)
}

/// A button that keeps its highlight while the associated menu or panel is open.
pub fn disclosure(
    id: &'static str,
    h: f32,
    open: bool,
    label: SharedString,
    t: &Theme,
) -> Stateful<Div> {
    let key = SharedString::from(id);
    let face = control_face()
        .h(px(h))
        .id(id)
        .cursor_pointer()
        .text_color(white(ink::FULL))
        .bg(white(if open { fill::ACTIVE } else { fill::BUTTON }))
        .when(!open, |d| d.child(hover_edge(&key, radius::CONTROL, 0.06)))
        .active(|s| s.bg(white(0.18)));
    crate::a11y::disclosure(id, keyboard(track_hover(face, key), t), open).a11y_name(label)
}

pub fn picker(
    id: &'static str,
    label: impl Into<SharedString>,
    h: f32,
    open: bool,
    t: &Theme,
) -> Stateful<Div> {
    let label = label.into();
    disclosure(id, h, open, label.clone(), t)
        .child(div().relative().child(label))
        .child(
            icon("arrow-down-01", 16., white(ink::NOTE))
                .relative()
                .with_transformation(gpui::Transformation::rotate(gpui::radians(if open {
                    std::f32::consts::PI
                } else {
                    0.
                }))),
        )
}

/// The mockup's `WIDE_FIELD` look on a field built for the old one: 44 px, up to 560 px wide,
/// 12 px corners, white at 7 % (11 % while typed in), 14 px Geist.
pub fn wide_field(field: Stateful<Div>, focused: bool) -> Stateful<Div> {
    field
        .w_full()
        .max_w(px(560.))
        .h(px(FIELD_HEIGHT))
        .px(px(16.))
        .rounded(px(radius::ROW))
        .bg(white(if focused {
            fill::FIELD_FOCUS
        } else {
            fill::FIELD
        }))
        .font_family(horizon_theme::glass::FONT)
        .text_size(px(14.))
        .relative()
}

/// Whether the pages being built draw the glass look: helpers with no theme at hand ask.
pub fn on() -> bool {
    ON.get()
}

/// Set as each frame's pages start being built.
pub fn set_on(on: bool) {
    ON.set(on);
    BACKS.set(0);
}

/// Set as each frame's pages start being built: the colours for the player's accent.
pub fn set_look(look: Glass) {
    LOOK.set(look);
}

/// The look's colours.
pub fn look() -> Glass {
    LOOK.get()
}

/// Set as each frame's pages start being built: the flourishes the player keeps.
pub fn set_effects(effects: Effects) {
    EFFECTS.set(effects);
}

/// The flourishes the player keeps (Settings > Appearance).
pub fn effects() -> Effects {
    EFFECTS.get()
}

/// A two-colour fill from `from` to `to` at `angle`, or `from` alone with Gradients off.
pub fn grad(angle: f32, from: Hsla, to: Hsla) -> gpui::Background {
    if effects().gradients {
        gpui::linear_gradient(
            angle,
            gpui::linear_color_stop(from, 0.),
            gpui::linear_color_stop(to, 1.),
        )
    } else {
        from.into()
    }
}

/// A menu or popover coming in as it opens, under `key`: a fade and a few pixels' drop
/// ([`crate::motion::appear`]). `el` must be `relative` (popovers and plates are).
pub fn drop_in<E: Styled>(key: &str, el: E) -> E {
    let p = crate::motion::appear(key, crate::motion::POP);
    el.opacity(p.clamp(0., 1.))
        .top(px(-crate::motion::POP_RISE * (1. - p)))
}

/// `shadows` with Glow on; none with it off.
pub fn glows(shadows: Vec<gpui::BoxShadow>) -> Vec<gpui::BoxShadow> {
    if effects().glow {
        shadows
    } else {
        Vec::new()
    }
}

/// White at `a`: the dark look's ink and fills. In light, the ink at `a`, so every part keeps
/// its weight on the light plates.
pub fn white(a: f32) -> Hsla {
    if light() {
        color(INK).opacity(a)
    } else {
        gpui::white().opacity(a)
    }
}

/// A colour of the look (`0xrrggbb`).
pub fn color(c: u32) -> Hsla {
    rgb(c).into()
}

/// Text at `size` px in Geist, white at `a`, at `weight`.
pub fn text(size: f32, weight: FontWeight, a: f32) -> Div {
    div()
        .font_family(horizon_theme::glass::FONT)
        .text_size(px(size))
        .line_height(px((size * 1.4).round()))
        .font_weight(weight)
        .text_color(white(a))
}

/// OpenType tabular figures (`tnum`): gives digits `0`–`9` equal advance width in bundled
/// fonts that support it so live numbers do not shift surrounding text.
pub fn tabular_nums() -> gpui::FontFeatures {
    static TNUM: std::sync::OnceLock<gpui::FontFeatures> = std::sync::OnceLock::new();
    TNUM.get_or_init(|| gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

/// Enables OpenType tabular figures (`tnum`) on an element and its descendants without
/// switching away from the UI font family.
pub fn tabular<E: Styled>(el: E) -> E {
    el.font_features(tabular_nums())
}

/// The widths text was laid out in, by key, as [`room`] recorded them on the last frame: what
/// [`cut`] compares a text's own width against.
pub type Rooms = Rc<RefCell<HashMap<SharedString, f32>>>;

/// Fills its (relative) parent and records the parent's laid-out width in `rooms` under `key`.
pub fn room(rooms: &Rooms, key: SharedString) -> impl IntoElement {
    let rooms = rooms.clone();
    gpui::canvas(
        move |bounds, _, _| {
            rooms.borrow_mut().insert(key, f32::from(bounds.size.width));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Whether `text` in `family` at `size` and `weight` is wider than the room recorded under `key`,
/// so a truncating parent cuts it: decides a full-text hover label. False until a room is known.
pub fn cut(
    cx: &App,
    rooms: &Rooms,
    key: &str,
    text: &str,
    family: &'static str,
    size: f32,
    weight: FontWeight,
) -> bool {
    let Some(room) = rooms.borrow().get(key).copied() else {
        return false;
    };
    let system = cx.text_system();
    let font = system.resolve_font(&gpui::Font {
        weight,
        ..gpui::font(family)
    });
    let width: f32 = text
        .chars()
        .filter_map(|c| system.advance(font, px(size), c).ok())
        .map(|a| f32::from(a.width))
        .sum();
    width > room + 0.5
}

/// One of the mockup's Hugeicons, stroked in `color`.
pub fn icon(name: &'static str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(format!("icons/glass/{name}.svg"))
        .flex_none()
        .size(px(size))
        .text_color(color)
}

/// A layer filling its parent, round at `r`, for hover fills.
fn layer(r: f32) -> impl Fn() -> Div {
    move || div().absolute().top_0().left_0().size_full().rounded(px(r))
}

/// `id`'s fill eased between `from` (white at that opacity) and `to` while hovered, as the
/// mockup's `transition-colors` does.
fn hover_fill(id: &SharedString, r: f32, from: f32, to: f32) -> gpui::AnyElement {
    hover_edge(id, r, to - from)
}

/// `id`'s hover layer: a white fill at `fill`, eased in and out. No outline: the launcher draws
/// none.
pub(crate) fn hover_edge(id: &SharedString, r: f32, fill: f32) -> gpui::AnyElement {
    hover_fade(
        id,
        move || div().absolute().top_0().left_0().size_full().rounded(px(r)),
        move |d, t| d.bg(white(fill * t)),
    )
}

/// A hover layer that hears the pointer itself, for an element with no id, or with hoverable
/// parts in it ([`track_hover`] lights one element at a time, so a row would go dark under its own
/// button): `paint` draws it at 0 (rest) to 1 (hovered), eased in and out on QUICK, at once under
/// reduced motion, turning back from wherever it had got to when the pointer changes its mind.
/// Put it first in a `relative` element, so the content is drawn over it. At rest it draws
/// nothing and plays nothing.
fn hover_back(inset: f32, r: f32, paint: impl Fn(Div, f32) -> Div + 'static) -> AnyElement {
    let n = BACKS.get();
    BACKS.set(n + 1);
    // Named by its place in the frame's build: the pages are built in the same order each frame.
    // shortcut: a row hovered as its page is swapped by the keyboard may stay lit until the
    // pointer moves over it; give the callers ids if that shows.
    let id = SharedString::from(format!("hover-back-{n}"));
    let hovered = BACK_HOVER.with_borrow(|all| all.get(&id).copied().unwrap_or(false));
    // A leave partway through turns back from wherever it had got to.
    let t = crate::motion::toward(&id, hovered, horizon_theme::QUICK);
    let shown = (hovered || t > 0.).then(|| {
        paint(
            div()
                .absolute()
                .top(px(inset))
                .left(px(inset))
                .right(px(inset))
                .bottom(px(inset))
                .rounded(px(r)),
            t,
        )
    });
    let key = id.clone();
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .on_hover(move |hovered, window, _| {
            BACK_HOVER.with_borrow_mut(|all| {
                all.insert(key.clone(), *hovered);
            });
            window.refresh();
        })
        .children(shown)
        .into_any_element()
}

/// [`hover_back`] as [`hover_edge`]: white at `fill`.
pub fn back_edge(r: f32, fill: f32) -> AnyElement {
    hover_back(0., r, move |d, t| d.bg(white(fill * t)))
}

/// [`hover_back`] in one colour (white at a few %, a dark tint, the danger red).
pub fn back_tint(r: f32, c: Hsla) -> AnyElement {
    hover_back(0., r, move |d, t| d.bg(c.opacity(c.a * t)))
}

/// A lifting card's glow under it, at `t` of its strength (the site's `0 14px 36px -12px`).
fn lift_glow(t: f32) -> Vec<gpui::BoxShadow> {
    glows(vec![gpui::BoxShadow {
        color: color(look().accent).opacity(0.6 * t),
        offset: gpui::point(px(0.), px(14.)),
        blur_radius: px(36.),
        spread_radius: px(-12.),
        inset: false,
    }])
}

/// The accent's lighter end, for the primary button's gradient (the mockup's `--accent2`).
pub fn accent2() -> u32 {
    horizon_theme::glass::mix_oklab(look().accent, 0xffffff, 0.25)
}

/// `d`, a card built by [`card`] with its children in, wrapped to rise [`crate::motion::LIFT`] px
/// on the spring while the pointer is on it: its outline warms from white to the accent and a glow
/// opens under it, as the site's cards do. Pressing sinks it [`crate::motion::PRESS`] px instead.
pub fn lift(id: &SharedString, d: Stateful<Div>) -> AnyElement {
    crate::hover_move(
        id,
        d.active(|s| s.top(px(crate::motion::PRESS))),
        move |d, t| d.top(px(-crate::motion::LIFT * t)).shadow(lift_glow(t)),
    )
}

/// The site's card: white at 3.5 %, a quiet 1 px outline, `r` corners, its hover eased by [`lift`].
/// The look (outline, rise, glow) is [`lift`]'s; a card that should not lift takes this alone.
pub fn card(id: impl Into<SharedString>, r: f32, t: &Theme) -> Stateful<Div> {
    let id = id.into();
    keyboard(
        track_hover(
            div()
                .id(id.clone())
                .relative()
                .rounded(px(r))
                .bg(white(0.035))
                .cursor_pointer(),
            id,
        ),
        t,
    )
}

/// Cuts what a box draws at its straight edges. Use it, never `overflow_hidden`, on a box with
/// rounded corners: GPUI then clips along the curve, and its Direct3D shader for that draws
/// nothing at all on some AMD cards (#23691). Whatever reaches a corner rounds itself instead
/// (`rounded` on the picture, [`filled`], [`band`]).
pub trait CutStraight: Styled {
    // One axis is enough: GPUI cuts at all four edges but keeps the cut a rectangle.
    // `min_h_0` keeps the box as free to shrink as `overflow_hidden` leaves it.
    fn cut_straight(self) -> Self {
        self.overflow_x_hidden().min_h_0()
    }
}

impl<T: Styled> CutStraight for T {}

/// The first `fraction` of the box it sits in, in `c`, round where the box is (`r`).
pub fn filled(r: f32, fraction: f32, c: Hsla) -> AnyElement {
    let fraction = fraction.clamp(0., 1.);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let mut shown = bounds;
            shown.size.width = bounds.size.width * fraction;
            let mask = gpui::ContentMask { bounds: shown };
            window.with_content_mask(Some(mask), |window| {
                window.paint_quad(gpui::fill(bounds, c).corner_radii(px(r)));
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// A moving band over the box it sits in: `background` from `left` for `width` (both parts of the
/// box's width), cut by the box's `r` corners.
fn band(
    r: f32,
    left: f32,
    width: f32,
    background: impl Into<gpui::Background>,
) -> impl IntoElement {
    let background = background.into();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let mut band = bounds;
            band.origin.x += bounds.size.width * left;
            band.size.width = bounds.size.width * width;
            for row in rounded_rows(bounds, px(r), 1. / window.scale_factor()) {
                let mask = gpui::ContentMask { bounds: row };
                window.with_content_mask(Some(mask), |window| {
                    window.paint_quad(gpui::fill(band, background));
                });
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// `bounds` with `r` corners as rectangles: one row each `step` px through the corners, and what
/// lies between them whole.
fn rounded_rows(bounds: gpui::Bounds<Pixels>, r: Pixels, step: f32) -> Vec<gpui::Bounds<Pixels>> {
    let r = f32::from(r.min(bounds.size.width / 2.).min(bounds.size.height / 2.)).max(0.);
    let count = (r / step).ceil() as usize;
    let row = |inset: f32, top: f32, bottom: f32| {
        gpui::Bounds::from_corners(
            gpui::point(bounds.left() + px(inset), bounds.top() + px(top)),
            gpui::point(bounds.right() - px(inset), bounds.top() + px(bottom)),
        )
    };
    let height = f32::from(bounds.size.height);
    let mut rows = vec![row(0., r, height - r)];
    for i in 0..count {
        let (top, bottom) = (i as f32 * step, ((i + 1) as f32 * step).min(r));
        let up = r - (top + bottom) / 2.;
        let inset = r - (r * r - up * up).sqrt();
        rows.push(row(inset, top, bottom));
        rows.push(row(inset, height - bottom, height - top));
    }
    rows
}

/// One pass of light across a primary button while the pointer is on it (the site's sheen): a
/// narrow band of white sliding through on its ease, and back the way it came when the pointer
/// leaves. Put it inside the button, before its label; `r` is the button's corners. Reduced motion
/// shows nothing.
pub fn sheen(id: &SharedString, r: f32) -> AnyElement {
    if crate::motion::still() || !effects().sheen {
        // Out of the flow: an in-flow rest div would sit in the button's gap and widen it.
        return div().absolute().into_any_element();
    }
    // One slow pass of light, as the site plays it (750 ms on a long ease-in-out).
    const SHEEN: horizon_theme::Motion = horizon_theme::Motion {
        name: "sheen",
        ms: 750,
        curve: [0.3, 0.7, 0.2, 1.],
    };
    crate::hover_ease(
        id,
        || div().absolute().top_0().left_0().size_full(),
        move |d, t| {
            // shortcut: GPUI gradients stop at two colours, so the sheen fades in but not
            // out again; a second band mirrored would restore the full pass.
            let light = gpui::linear_gradient(
                105.,
                gpui::linear_color_stop(gpui::white().opacity(0.), 0.),
                gpui::linear_color_stop(gpui::white().opacity(0.3), 1.),
            );
            d.child(band(r, -0.6 + 1.65 * t, 0.55, light))
        },
        SHEEN,
    )
}

/// The state dot before a row's second line (`Dot`): live green, amber for busy (the mockup
/// pulses it) and for a warning, the accent's soft shade (given) for an update, white at 35 % for
/// nothing yet.
#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Live,
    Busy,
    Warn,
    Accent(u32),
    Off,
}

pub fn dot(tone: Tone) -> Div {
    let c = match tone {
        Tone::Live => live(),
        Tone::Busy | Tone::Warn => warn(),
        Tone::Accent(soft) => color(soft),
        Tone::Off => white(0.35),
    };
    div().flex_none().size(px(7.)).rounded_full().bg(c)
}

/// The progress bar (`Bar`): 4 px, white at 12 %, filled in the accent's soft shade.
pub fn bar(value: f32, accent_soft: u32) -> Div {
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(white(fill::ACTIVE))
        .child(
            div()
                .h_full()
                .rounded_full()
                // Never narrower than its round ends, which would stick out of the track's.
                .when(value > 0., |d| d.min_w(px(4.)))
                .w(gpui::relative(value.clamp(0., 1.)))
                .bg(color(accent_soft)),
        )
}

/// A sidebar row (an instance, a server): `rounded-[12px] p-2`, white at 10 % when it is the one
/// shown, 5 % under the pointer. Its icon and lines go in as children; `pr` leaves room for a
/// button laid over its right end.
pub fn row(id: impl Into<SharedString>, current: bool, pr: f32, t: &Theme) -> Stateful<Div> {
    let id = id.into();
    let d = div()
        .id(id.clone())
        .relative()
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .p(px(8.))
        .pr(px(pr))
        .rounded(px(radius::ROW))
        .cursor_pointer();
    // The one shown: tinted with the accent and outlined in it.
    let d = if current {
        d.bg(color(look().accent).opacity(0.16))
    } else {
        d.child(hover_edge(&id, radius::ROW, fill::ROW_HOVER))
    };
    keyboard(track_hover(d, id), t)
}

/// A row's two lines: the name (14 px semibold) and its state after a dot (12.5 px, white at
/// 65 %), both at the page's 1.5 line height.
pub fn row_text(name: impl Into<SharedString>, state: (Tone, String)) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            text(14., FontWeight::SEMIBOLD, ink::FULL)
                .line_height(px(21.))
                .truncate()
                .child(name.into()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .child(dot(state.0))
                .child(
                    text(12.5, FontWeight::NORMAL, ink::MUTED)
                        .line_height(px(18.75))
                        .truncate()
                        .child(state.1),
                ),
        )
}

/// A square button with one icon (`ICON_BUTTON`): white at 65 %, white with a 8 % fill under
/// the pointer, white with 12 % while `active`.
#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    name: &'static str,
    size: f32,
    icon_size: f32,
    r: f32,
    active: bool,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let label: SharedString = label.into();
    let group = SharedString::from(format!("{id}-group"));
    let d = div()
        .id(id.clone())
        .group(group.clone())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(r))
        .cursor_pointer();
    let d = if active {
        d.bg(white(fill::ACTIVE))
    } else {
        d.child(hover_fill(&id, r, 0., fill::BUTTON))
    };
    let glyph = icon(
        name,
        icon_size,
        white(if active { ink::FULL } else { ink::MUTED }),
    )
    .relative()
    .group_hover(group, |s| s.text_color(white(ink::FULL)));
    let a11y_id = id.clone();
    crate::a11y::control(
        a11y_id,
        keyboard(track_hover(d.child(glyph), id), t),
        gpui::Role::Button,
        label,
    )
}

/// A top-bar page, as the site's nav: a naked tab — no plate, no pill — its label brightening and
/// a faint fill arriving under the pointer, with the sunrise bar growing under it: a gradient
/// line, half out on hover and all the way out with a glow on the page it names (`open`).
pub fn nav_tab(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    open: bool,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let look = look();
    let bar = div()
        .absolute()
        .bottom(px(1.))
        .h(px(2.))
        .rounded(px(2.))
        .bg(grad(90., color(look.accent_soft), color(look.accent)));
    let bar = if open {
        bar.left(px(12.))
            .right(px(12.))
            .shadow(glows(vec![gpui::BoxShadow {
                color: color(look.accent).opacity(0.9),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(10.),
                spread_radius: px(0.),
                inset: false,
            }]))
            .into_any_element()
    } else {
        // Grows from the middle out to 80 % of the tab, at 70 % strength, on the spring.
        crate::hover_ease(
            &id,
            move || {
                div()
                    .absolute()
                    .bottom(px(1.))
                    .h(px(2.))
                    .rounded(px(2.))
                    .bg(grad(90., color(look.accent_soft), color(look.accent)))
            },
            move |d, t| {
                d.left(gpui::relative(0.5 - 0.4 * t))
                    .right(gpui::relative(0.5 - 0.4 * t))
                    .opacity(0.7 * t)
            },
            crate::motion::SPRING,
        )
    };
    let label: SharedString = label.into();
    let name = label.clone();
    let a11y_id = id.clone();
    crate::a11y::tab(
        a11y_id,
        keyboard(
            track_hover(
                div()
                    .id(id.clone())
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(36.))
                    .px(px(13.))
                    .rounded(px(radius::CONTROL))
                    .cursor_pointer()
                    .font_family(horizon_theme::glass::FONT)
                    .text_size(px(14.5))
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white(if open { ink::FULL } else { ink::MUTED }))
                    .when(!open, |d| {
                        d.hover(|s| s.text_color(white(ink::FULL)))
                            .child(back_tint(radius::CONTROL, white(0.04)))
                    })
                    .child(div().relative().child(label))
                    .child(bar),
                id,
            ),
            t,
        ),
        name,
        open,
    )
}
const MENU_FONT_SIZE: f32 = 14.;
const MENU_ICON_SIZE: f32 = 17.;
const MENU_ROW_GAP: f32 = 12.;
const MENU_ROW_PADDING: f32 = 12.;
const POPOVER_PADDING: f32 = 6.;

/// Width needed to fit the longest translated row, including the icon and both paddings.
pub fn menu_content_width(window: &Window, labels: &[&str]) -> f32 {
    let font = gpui::font(horizon_theme::glass::FONT);
    let widest = labels
        .iter()
        .map(|&label| {
            let run = TextRun {
                len: label.len(),
                font: font.clone(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                SharedString::from(label.to_owned()),
                px(MENU_FONT_SIZE),
                &[run],
                None,
            );
            f32::from(line.width)
        })
        .fold(0., f32::max);
    widest.ceil() + MENU_ICON_SIZE + MENU_ROW_GAP + 2. * (MENU_ROW_PADDING + POPOVER_PADDING)
}

/// A popover's row (`MENU_ROW`): 40 px, 14 px text after a 17 px icon at 60 %, white at 7 %
/// under the pointer. `danger` colours it as the mockup's Delete.
pub fn menu_row(
    id: impl Into<SharedString>,
    name: &'static str,
    label: impl Into<SharedString>,
    danger: bool,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let (fg, icon_color) = if danger {
        let c = self::danger();
        (c, c)
    } else {
        (white(ink::FULL), white(ink::NOTE))
    };
    let hover_color = if danger {
        rgba(horizon_theme::glass::DANGER_HOVER << 8 | 0x1f).into()
    } else {
        white(0.07)
    };
    let d = div()
        .id(id.clone())
        .relative()
        .flex()
        .items_center()
        .gap(px(MENU_ROW_GAP))
        .h(px(40.))
        .w_full()
        .px(px(MENU_ROW_PADDING))
        .rounded(px(radius::CONTROL))
        .cursor_pointer()
        .child(hover_fade(&id, layer(radius::CONTROL), move |d, a| {
            d.bg(hover_color.opacity(hover_color.a * a))
        }))
        .child(icon(name, MENU_ICON_SIZE, icon_color).relative())
        .child(
            text(MENU_FONT_SIZE, FontWeight::NORMAL, 1.)
                .relative()
                .min_w_0()
                .truncate()
                .text_color(fg)
                .child(label.into()),
        );
    keyboard(track_hover(d, id), t)
}

/// A popover (`POPOVER`): the cards' glass (the mockup's darker `hzl-float` read as a different
/// material beside them), round at 16 with 6 px around its rows, a shadow setting it above the
/// card under it.
pub fn popover(width: f32) -> Div {
    crate::glass::glass_plate(radius::POPOVER)
        .shadow_lg()
        .w(px(width))
        .p(px(POPOVER_PADDING))
        .flex()
        .flex_col()
}

/// What a dialog or the palette lays over the launcher (`bg-[#07050f]/50 backdrop-blur-xl`):
/// GPUI can't blur what it drew, so the scene's blurred copy (a menu's, `hzl-float`) covers the
/// page. The scrim goes over it.
pub fn scrim_backdrop() -> impl IntoElement {
    crate::glass::backdrop(crate::glass::Kind::Float, 0.)
}

/// The scrim over [`scrim_backdrop`]: 50 % in the dark look, 20 % in light, so the dimmed
/// launcher stays day-lit.
pub fn scrim() -> Hsla {
    color(horizon_theme::glass::SCRIM).opacity(if light() { 0.2 } else { 0.5 })
}

/// A dialog's plate, round at `radius` (`hzl-glass` over the scrim): its piece of the scene
/// under the scrim's dimming, then the plates' white. The content goes after it.
pub fn dialog_plate(radius: f32) -> Div {
    let layer = |c: Hsla| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(radius))
            .bg(c)
    };
    crate::glass::glass_plate(radius)
        // Light plates are already day-lit: no dimming under them.
        .child(layer(
            color(horizon_theme::glass::SCRIM).opacity(if light() { 0. } else { 0.5 }),
        ))
        .child(layer(white(horizon_theme::glass::TINT)))
}

/// Text on a white button (`SOLID`): `#100a1f`, medium.
pub fn solid(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    h: f32,
    size: f32,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let label: SharedString = label.into();
    let name = label.clone();
    let a11y_id = id.clone();
    let el = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(8.))
        // `h` is the least height: a label that wraps in a narrow button (a long translation)
        // grows it instead of spilling out of it.
        .min_h(px(h))
        .py(px(4.))
        .px(px(16.))
        .rounded(px(radius::CONTROL))
        .text_center()
        .bg(paper())
        .cursor_pointer()
        .hover(|s| {
            s.opacity(0.94).shadow(vec![gpui::BoxShadow {
                color: gpui::black().opacity(0.25),
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(14.),
                spread_radius: px(0.),
                inset: false,
            }])
        })
        .active(|s| s.opacity(0.85))
        .font_family(horizon_theme::glass::FONT)
        .text_size(px(size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(on_paper())
        .child(label);
    crate::a11y::control(a11y_id, keyboard(el, t), gpui::Role::Button, name)
}

/// A big square button with one icon (`BIG_ICON`): 56 px, white at 8 %, 13 % under the pointer;
/// the glyph white at 80 %, white under the pointer.
pub fn big_icon(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    name: &'static str,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let label: SharedString = label.into();
    let a11y_id = id.clone();
    let group = SharedString::from(format!("{id}-group"));
    let glyph = icon(name, 21., white(ink::STRONG))
        .group_hover(group.clone(), |s| s.text_color(white(ink::FULL)));
    let el = keyboard(
        div()
            .id(id)
            .group(group)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(56.))
            .rounded(px(radius::LARGE))
            .bg(white(fill::BUTTON))
            .active(|s| s.bg(white(0.18)))
            .cursor_pointer()
            .child(back_edge(radius::LARGE, 0.05))
            .child(glyph.relative()),
        t,
    );
    crate::a11y::control(a11y_id, el, gpui::Role::Button, label)
}

/// A menu row with a note under its label (`MENU_ITEM`): 14 px medium over 12 px at 55 %, white
/// at 7 % under the pointer; at 40 % when `locked`. A mark (a tick) can follow on the right.
pub fn menu_item(
    id: impl Into<SharedString>,
    label: SharedString,
    note: String,
    locked: bool,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let name = label.clone();
    let description = note.clone();
    let a11y_id = id.clone();
    let d = div()
        .id(id.clone())
        .relative()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(radius::CONTROL))
        .when(!locked, |d| {
            d.cursor_pointer()
                .child(hover_fade(&id, layer(radius::CONTROL), |d, a| {
                    d.bg(white(0.07 * a))
                }))
        })
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    text(14., FontWeight::MEDIUM, ink::FULL)
                        .line_height(px(21.))
                        .child(label),
                )
                .child(
                    text(12., FontWeight::NORMAL, ink::QUIET)
                        .line_height(px(18.))
                        .truncate()
                        .child(note),
                ),
        );
    let d =
        crate::a11y::control(a11y_id, d, gpui::Role::MenuItem, name).aria_description(description);
    if locked {
        return d.opacity(0.4);
    }
    keyboard(track_hover(d, id), t)
}

/// A dropdown's choice: its name on one line, 36 tall, the accent's tick on the one `picked`.
pub fn pick_row(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    picked: bool,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let label: SharedString = label.into();
    let name = label.clone();
    let a11y_id = id.clone();
    let d = div()
        .id(id.clone())
        .relative()
        .flex()
        // A capped popover scrolls instead of compressing every choice to fit.
        .flex_none()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .h(px(36.))
        .w_full()
        .px(px(12.))
        .rounded(px(radius::CONTROL))
        .cursor_pointer()
        .child(hover_fade(&id, layer(radius::CONTROL), |d, a| {
            d.bg(white(0.07 * a))
        }))
        .child(
            text(14., FontWeight::NORMAL, ink::FULL)
                .relative()
                .truncate()
                .child(label),
        )
        .children(picked.then(|| icon("tick-02", 17., color(look().accent_soft)).relative()));
    crate::a11y::control(
        a11y_id,
        keyboard(track_hover(d, id), t),
        gpui::Role::MenuItem,
        name,
    )
    .aria_selected(picked)
}

/// A quiet button (`QUIET`): white at 8 %, 14 % under the pointer, 14 px medium, `h` tall.
pub fn quiet(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    h: f32,
    t: &Theme,
) -> Stateful<Div> {
    quiet_icon(id, None, label, h, t)
}

/// A [`quiet`] button at work: the accent fills it from the left as `fraction` grows, gliding
/// between the fractions it is told, with the percentage after `label`. Before the first
/// fraction (none, or 0) a soft band of the accent sweeps across it instead. Presses nothing.
pub fn progress_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    fraction: Option<f32>,
    h: f32,
) -> Stateful<Div> {
    let id = id.into();
    let accent = color(look().accent);
    let full = || div().absolute().top_0().left_0().size_full();
    let bar = match fraction.filter(|f| *f > 0.) {
        Some(f) => {
            let f = crate::motion::follow(&id, f.clamp(0., 1.), horizon_theme::MOVE);
            filled(radius::CONTROL, f, accent.opacity(0.55))
        }
        None if crate::motion::still() => full().into_any_element(),
        None => full()
            .with_animation(
                SharedString::from(format!("{id}-sweep")),
                gpui::Animation::new(std::time::Duration::from_millis(1200))
                    .repeat()
                    .with_easing(gpui::ease_in_out),
                move |d, p| {
                    let sweep = gpui::linear_gradient(
                        90.,
                        gpui::linear_color_stop(accent.opacity(0.), 0.),
                        gpui::linear_color_stop(accent.opacity(0.45), 1.),
                    );
                    d.child(band(radius::CONTROL, -0.35 + 1.35 * p, 0.35, sweep))
                },
            )
            .into_any_element(),
    };
    let percent = fraction
        .filter(|f| *f > 0.)
        .map(|f| format!("{:.0}%", (f * 100.).clamp(0., 100.)));
    control_face()
        .h(px(h))
        .id(id)
        .min_w(px(120.))
        .cut_straight()
        .bg(white(fill::BUTTON))
        .cursor_default()
        .text_color(white(ink::FULL))
        .child(bar)
        .child(div().relative().child(label.into()))
        .children(
            percent.map(|p| tabular(div().relative().text_color(white(ink::STRONG))).child(p)),
        )
}

/// [`quiet`] with a 16 px icon before its label.
pub fn quiet_icon(
    id: impl Into<SharedString>,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    h: f32,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let label: SharedString = label.into();
    let name = label.clone();
    let a11y_id = id.clone();
    let d = control_face()
        .h(px(h))
        .id(id.clone())
        .bg(white(fill::BUTTON))
        .active(|s| s.bg(white(0.18)))
        .cursor_pointer()
        .text_color(white(ink::FULL))
        .child(hover_edge(&id, radius::CONTROL, 0.06))
        .children(icon_name.map(|n| icon(n, 16., white(ink::FULL)).relative()))
        .child(div().relative().child(label));
    crate::a11y::control(
        a11y_id,
        keyboard(track_hover(d, id), t),
        gpui::Role::Button,
        name,
    )
}

/// An interactive list row (`ROW`): `rounded-[12px] px-3 py-2.5`, white at 6 % under the pointer.
/// It runs an action on click, Enter or Space, so it is a Tab stop with a focus ring. `on_hover`
/// hears the pointer come and go too, for rows that show their actions then. `held`: the row
/// keeps its fill while the pointer is on one of its buttons or its menu is open, as CSS's
/// `:hover` stays on a parent.
pub fn list_row(
    id: impl Into<SharedString>,
    held: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    t: &Theme,
) -> Stateful<Div> {
    list_row_impl(id, held, on_hover, t, true)
}

/// A container list row: the same look as [`list_row`], for rows whose actions all live on child
/// controls. It keeps the subtle hover tint that reveals those controls, but is not a Tab stop
/// and shows no focus ring.
pub fn list_row_static(
    id: impl Into<SharedString>,
    held: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    t: &Theme,
) -> Stateful<Div> {
    list_row_impl(id, held, on_hover, t, false)
}

fn list_row_impl(
    id: impl Into<SharedString>,
    held: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    t: &Theme,
    interactive: bool,
) -> Stateful<Div> {
    let id = id.into();
    let key = id.clone();
    let a11y_id = id.clone();
    let fill = if held && !hover_is(&id) {
        layer(radius::ROW)()
            .bg(white(fill::ROW_HOVER))
            .into_any_element()
    } else {
        hover_fill(&id, radius::ROW, 0., fill::ROW_HOVER)
    };
    let d = div()
        .id(id.clone())
        .relative()
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(radius::ROW))
        .child(fill)
        .on_hover(move |hovered, window, cx| {
            note_hover(&key, *hovered, window);
            on_hover(hovered, window, cx);
        });
    let d = if interactive { keyboard(d, t) } else { d };
    crate::a11y::role(a11y_id, d, gpui::Role::ListItem)
}

/// A list row's two lines: the name (14 px medium) and a note (13 px, white at 55 %).
pub fn list_text(name: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            text(14., FontWeight::MEDIUM, ink::FULL)
                .line_height(px(21.))
                .truncate()
                .child(name.into()),
        )
        .child(
            text(13., FontWeight::NORMAL, ink::QUIET)
                .line_height(px(19.5))
                .truncate()
                .child(note.into()),
        )
}

/// A tab's line while it has nothing to list (`Empty`): 14 px, white at 60 %, `px-3 py-10`.
pub fn empty() -> Div {
    text(14., FontWeight::NORMAL, ink::NOTE)
        .line_height(px(21.))
        .px(px(12.))
        .py(px(40.))
}

/// The line over a tab's list (`px-3 pb-2`): its note at 13 px, white at 60 %, then buttons.
pub fn list_head(note: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .px(px(12.))
        .pb(px(8.))
        .child(
            text(13., FontWeight::NORMAL, ink::NOTE)
                .line_height(px(19.5))
                .min_w_0()
                .truncate()
                .child(note.into()),
        )
}

/// A link in a line of text (`font-medium text-white underline-offset-4 hover:underline`).
pub fn link(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: &Theme,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let name = label.clone();
    let a11y_id = id.clone();
    let d = div()
        .id(id)
        .font_weight(FontWeight::MEDIUM)
        .text_color(white(ink::FULL))
        .cursor_pointer()
        .hover(|s| s.underline())
        .child(label);
    crate::a11y::control(a11y_id, keyboard(d, t), gpui::Role::Link, name)
}

/// A field (`WIDE_FIELD`): 44 px, round at 12, white at 7 %, 11 % with the focus, 14 px. Red at
/// 12 % while what it holds is refused.
pub fn field(focused: bool, invalid: bool) -> Div {
    let bg: Hsla = if invalid {
        rgba(horizon_theme::glass::DANGER_HOVER << 8 | 0x1f).into()
    } else {
        white(if focused {
            fill::FIELD_FOCUS
        } else {
            fill::FIELD
        })
    };
    div()
        .relative()
        .flex()
        .items_center()
        .h(px(FIELD_HEIGHT))
        .px(px(16.))
        .cut_straight()
        .rounded(px(radius::ROW))
        .bg(bg)
        .child(back_edge(radius::ROW, 0.))
        .font_family(horizon_theme::glass::FONT)
        .text_size(px(14.))
}

/// A switch (`Toggle`): 40×24, round; the accent with an `on_accent` knob on the right while on,
/// white at 14 % with a white knob at 70 % on the left while off.
pub fn toggle(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    accent: u32,
    on_accent: u32,
    t: &Theme,
) -> Stateful<Div> {
    keyboard(toggle_face(id, on, accent, on_accent), t).a11y_name(label)
}

/// The switch without a tab stop, for use inside a focusable label.
pub(super) fn toggle_face(
    id: impl Into<SharedString>,
    on: bool,
    accent: u32,
    on_accent: u32,
) -> Stateful<Div> {
    let id = id.into();
    let a11y_id = id.clone();
    // One eased value moves everything together: the knob slides, the accent fills the track
    // and the knob takes its ink, and a flip partway turns back from where it is.
    let p = crate::motion::settle(&format!("{id}-switch"), on, SWITCH);
    let lit = p.clamp(0., 1.);
    let knob = div()
        .absolute()
        .top(px(4.))
        .left(px(4. + 16. * p))
        .size(px(16.))
        .rounded_full()
        .bg(white(0.7))
        .child(
            div()
                .size_full()
                .rounded_full()
                .bg(color(on_accent))
                .opacity(lit),
        );
    let d = div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(40.))
        .h(px(24.))
        .rounded_full()
        .bg(white(fill::BUTTON_HOVER))
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded_full()
                .bg(color(accent))
                .opacity(lit),
        )
        .child(knob);
    crate::a11y::switch(a11y_id, d, on)
}

/// A switch's flip: the knob's slide and the track's colour together, settling with a hint of
/// give (the knob stays inside the track).
const SWITCH: horizon_theme::Motion = horizon_theme::Motion {
    name: "switch",
    ms: 240,
    curve: [0.3, 0.9, 0.3, 1.06],
};

/// The generic [`button`](crate::button) in the glass look, 38 px: `Primary` is the mockup's
/// `PLAY` (the accent, semibold), `Secondary` its `QUIET` (white at 8 %, 14 % under the pointer),
/// `Ghost` its text button (white at 70 %, white on 6 % under the pointer).
pub fn button(id: SharedString, label: SharedString, kind: Kind, t: &Theme) -> Stateful<Div> {
    let look = look();
    let name = label.clone();
    let a11y_id = id.clone();
    // The focusable wrapper owns the height so compact and tall actions resize the face too.
    let d = control_face().h_full();
    #[cfg(all(test, debug_assertions))]
    let d = d.debug_selector({
        let id = id.clone();
        move || format!("{id}-face")
    });
    let d = match kind {
        Kind::Primary => {
            let accent2 = self::accent2();
            d.cut_straight()
                .bg(grad(135., color(look.accent), color(accent2)))
                .text_color(color(look.on_accent))
                .font_weight(FontWeight::SEMIBOLD)
                .shadow(glows(vec![gpui::BoxShadow {
                    color: color(look.accent).opacity(0.7),
                    offset: gpui::point(px(0.), px(6.)),
                    blur_radius: px(22.),
                    spread_radius: px(-8.),
                    inset: false,
                }]))
                .hover(move |s| {
                    s.shadow(glows(vec![gpui::BoxShadow {
                        color: color(look.accent).opacity(0.95),
                        offset: gpui::point(px(0.), px(12.)),
                        blur_radius: px(34.),
                        spread_radius: px(-8.),
                        inset: false,
                    }]))
                })
                .child(sheen(&id, radius::CONTROL))
        }
        Kind::Secondary => d
            .bg(white(fill::BUTTON))
            .text_color(white(ink::FULL))
            .child(hover_edge(&id, radius::CONTROL, 0.06)),
        Kind::Ghost => d
            .text_color(white(ink::BODY))
            .hover(|s| s.text_color(white(ink::FULL)))
            .child(hover_edge(&id, radius::CONTROL, 0.06)),
    };
    let face = d.child(div().relative().child(label));
    let face = crate::press_fade(&id, face, move |d, p| {
        d.top(px(crate::motion::PRESS * p)).opacity(1. - 0.08 * p)
    });
    let base = div()
        .id(id.clone())
        .relative()
        .flex()
        .flex_none()
        .h(px(CONTROL_HEIGHT))
        .rounded(px(radius::CONTROL))
        .cursor_pointer()
        .child(face);
    crate::a11y::control(
        a11y_id,
        keyboard(track_hover(track_press(base, id.clone()), id), t),
        gpui::Role::Button,
        name,
    )
}

/// A pill's resting place (left, width) and the slide it plays: when it began, and from where.
type PillState = ((f32, f32), Option<(std::time::Instant, (f32, f32))>);

thread_local! {
    /// Where each segmented control's options were last drawn, and its pill: the option's place
    /// and width from the control's left edge; where the pill rests, and the slide it is playing
    /// (when it started, and where it came from) while one runs.
    static SEG_BOUNDS: RefCell<HashMap<String, Vec<(f32, f32)>>> = RefCell::new(HashMap::new());
    static SEG_PILL: RefCell<HashMap<String, PillState>> = RefCell::new(HashMap::new());
}

/// The pill's slide between a segmented control's options: quick, easing out to rest.
const SEG_SLIDE: horizon_theme::Motion = horizon_theme::Motion {
    name: "seg-slide",
    ms: 280,
    // Settles without overshooting: a pill bouncing past the first or last option was cut off
    // at the control's edge.
    curve: [0.22, 0.9, 0.3, 1.],
};

/// Where a row of options with a sliding pill starts: its options' places are kept from it.
pub type PillOrigin = Rc<Cell<Option<gpui::Point<Pixels>>>>;

/// Records the row's origin (an absolute layer filling the row).
pub fn pill_origin(origin: &PillOrigin) -> impl IntoElement {
    let origin = origin.clone();
    canvas(
        move |bounds, _, _| origin.set(Some(bounds.origin)),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Records option `i`'s place and width in row `id` (an absolute layer filling the option).
pub fn pill_probe(id: impl Into<String>, i: usize, origin: PillOrigin) -> impl IntoElement {
    let key = id.into();
    canvas(
        move |bounds, _, _| {
            if let Some(o) = origin.get() {
                let left = f32::from(bounds.origin.x - o.x);
                let width = f32::from(bounds.size.width);
                SEG_BOUNDS.with_borrow_mut(|all| {
                    let row = all.entry(key.clone()).or_default();
                    if row.len() <= i {
                        row.resize(i + 1, (0., 0.));
                    }
                    row[i] = (left, width);
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The pill of row `id`, drawn by `base` (absolute, its height set) at option `active`'s
/// recorded place, sliding there on [`SEG_SLIDE`] when it changes. None until the row has been
/// drawn once.
pub fn sliding_pill(id: &str, active: usize, base: impl Fn() -> Div) -> Option<AnyElement> {
    let at = SEG_BOUNDS.with_borrow(|all| {
        all.get(id)
            .and_then(|row| row.get(active).copied())
            .filter(|&(_, w)| w > 0.)
    })?;
    // A new place starts a slide; while one runs the pill keeps being built on its animation
    // (a rebuild that drops it would snap it to the end), and once it is done the pill rests.
    // Each slide plays once, keyed by when it began.
    let running = SEG_PILL.with_borrow_mut(|pills| {
        let entry = pills.entry(id.to_string()).or_insert((at, None));
        if entry.0 != at {
            entry.1 = Some((std::time::Instant::now(), entry.0));
            entry.0 = at;
        }
        match entry.1 {
            Some((since, from)) if since.elapsed() < SEG_SLIDE.duration() => Some((since, from)),
            _ => {
                entry.1 = None;
                None
            }
        }
    });
    Some(match running {
        None => base().left(px(at.0)).w(px(at.1)).into_any_element(),
        Some((since, from)) => {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            let start = *START.get_or_init(std::time::Instant::now);
            let key = ElementId::named_usize(
                format!("{id}-pill"),
                since.saturating_duration_since(start).as_micros() as usize,
            );
            base()
                .with_animation(key, crate::motion::eased(SEG_SLIDE), move |d, p| {
                    d.left(px(from.0 + (at.0 - from.0) * p))
                        .w(px(from.1 + (at.1 - from.1) * p))
                })
                .into_any_element()
        }
    })
}

/// A tab of a [`pill_strip`], `h` tall: one weight open or not (the pill and the ink mark the
/// open one, so no name changes width), a faint fill under the pointer otherwise.
pub fn pill_tab(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    h: f32,
    t: &Theme,
) -> Stateful<Div> {
    let id = id.into();
    let a11y_id = id.clone();
    crate::a11y::tab(
        a11y_id,
        keyboard(
            track_hover(
                div()
                    .id(id.clone())
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(7.))
                    .h(px(h))
                    .px(px(12.))
                    .rounded(px(radius::CONTROL))
                    .cursor_pointer()
                    .font_family(horizon_theme::glass::FONT)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white(if on { ink::FULL } else { ink::BODY }))
                    .when(!on, |d| {
                        d.child(hover_edge(&id, radius::CONTROL, 0.05))
                            .hover(|s| s.text_color(white(ink::FULL)))
                    }),
                id,
            ),
            t,
        ),
        label,
        on,
    )
}

/// A row of [`pill_tab`]s (`h` tall, `top` below the row's top edge) whose open one, `active`,
/// sits on a lit pane of glass that slides to the tab chosen. `row` lays the tabs out (its flex
/// and padding); the strip records where each one is drawn.
pub fn pill_strip(
    id: &'static str,
    active: usize,
    h: f32,
    top: f32,
    row: Div,
    tabs: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    let origin = PillOrigin::default();
    let row = row.relative().child(pill_origin(&origin)).children(
        tabs.into_iter()
            .enumerate()
            .map(|(i, tab)| tab.child(pill_probe(id, i, origin.clone()))),
    );
    let pill = sliding_pill(id, active, move || {
        div()
            .absolute()
            .top(px(top))
            .h(px(h))
            .rounded(px(radius::CONTROL))
            .bg(white(0.1))
    });
    // The pill first, so the names are drawn over it.
    div().relative().children(pill).child(row)
}

/// A 3 px inset keeps the moving pill concentric with the track.
pub fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    current: T,
    t: &Theme,
    on_pick: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let origin = PillOrigin::default();
    let mut seg = div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(radius::CONTROL))
        .bg(white(fill::BUTTON))
        .child(pill_origin(&origin));
    for (i, &(value, label)) in options.iter().enumerate() {
        let active = current == value;
        let pick = on_pick.clone();
        let origin = origin.clone();
        let key = id.to_string();
        let d = div()
            .id(SharedString::from(format!("{id}-{label}")))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(CONTROL_HEIGHT - 6.))
            .px(px(12.))
            .rounded(px(radius::CONTROL - 3.))
            .cursor_pointer()
            .font_family(horizon_theme::glass::FONT)
            .text_size(px(14.))
            .line_height(px(20.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(white(if active { ink::FULL } else { ink::MUTED }))
            .when(!active, |d| d.hover(|s| s.text_color(white(ink::FULL))))
            .child(crate::tr(label))
            .child(pill_probe(key, i, origin))
            .on_click(move |_: &ClickEvent, window, cx| pick(value, window, cx));
        let d = crate::a11y::radio(
            SharedString::from(format!("{id}-{label}")),
            d,
            crate::tr(label),
            active,
        );
        seg = seg.child(keyboard(d, t));
    }
    let active = options
        .iter()
        .position(|&(value, _)| value == current)
        .unwrap_or(0);
    let pill = sliding_pill(id, active, || {
        div()
            .absolute()
            .top(px(3.))
            .bottom(px(3.))
            .rounded(px(radius::CONTROL - 3.))
            .bg(color(look().accent).opacity(0.2))
            .shadow(glows(vec![gpui::BoxShadow {
                color: color(look().accent).opacity(0.8),
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(14.),
                spread_radius: px(-6.),
                inset: false,
            }]))
    });
    seg.children(pill)
}

/// A page's head (`PageHead`): its title in Bricolage, 46 px at this width
/// (`clamp(2.25rem, 3.6vw, 3rem)`), its note under it at 15 px on 1.55, white at 70 %, at most
/// 62 characters wide; 40 px above, 28 below.
pub fn page_head(title: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let note: SharedString = note.into();
    div()
        .flex()
        .flex_col()
        .pt(px(28. - crate::glass::CONTENT_INSET))
        .mb(px(20.))
        .child(
            // A compact title: the page's content, not its name, gets the height.
            div()
                .font_family(horizon_theme::glass::DISPLAY_FONT)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(32.))
                .line_height(px(36.))
                .text_color(white(ink::FULL))
                .child(title.into()),
        )
        .when(!note.is_empty(), |d| {
            d.child(
                text(14., FontWeight::NORMAL, ink::BODY)
                    .mt(px(8.))
                    .max_w(px(615.))
                    .line_height(px(23.25))
                    .child(note),
            )
        })
}

/// A small heading in a card (`h3`): 13 px, medium, white at 70 %.
pub fn card_heading(label: impl Into<SharedString>) -> Div {
    text(13., FontWeight::MEDIUM, ink::BODY)
        .line_height(px(19.5))
        .child(label.into())
}

/// A card's note: 13 px on 1.5, white at 55 %.
pub fn card_note(label: impl Into<SharedString>) -> Div {
    text(13., FontWeight::NORMAL, ink::QUIET)
        .line_height(px(19.5))
        .child(label.into())
}

/// A tooltip's view: one line on a solid float, for controls shown by their icon alone.
pub struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(360.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(radius::CONTROL))
            .bg(rgb(look().base))
            .font_family(horizon_theme::glass::FONT)
            .text_size(px(13.))
            .text_color(white(ink::FULL))
            .child(self.0.clone())
    }
}

/// `.tooltip(ui::tip(label))`: the label of an icon-only control, on hover.
pub fn tip(label: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    let label: SharedString = label.into();
    move |_, cx| cx.new(|_| Tip(label.clone())).into()
}

/// Verifies GPUI's OpenType `tnum` pipeline end-to-end through the real OS font shaper rather
/// than `NoopTextSystem` (which gives all glyphs equal width) or hand-rolled font table parsing.
/// Custom fonts without `tnum` simply render unmodded; macOS is skipped because `MacPlatform`
/// panics off the main thread in standard `cargo test` worker threads.
#[cfg(all(
    test,
    any(target_os = "linux", target_os = "freebsd", target_os = "windows")
))]
mod tabular_shaping_tests {
    use super::tabular_nums;
    use gpui::{
        px, Font, FontFeatures, FontWeight, SharedString, TextRun, TextSystem, WindowTextSystem,
    };
    use std::borrow::Cow;
    use std::sync::Arc;

    fn verify_shaping() {
        let platform = gpui_platform::current_platform(cfg!(not(target_os = "windows")));
        let text_system = Arc::new(TextSystem::new(platform.text_system()));
        text_system
            .add_fonts(vec![Cow::Borrowed(horizon_theme::fonts::GEIST_SEMIBOLD)])
            .expect("load Geist SemiBold");
        let shaper = WindowTextSystem::new(text_system);

        let width_for = |text: &'static str, features: FontFeatures| {
            let mut font = Font {
                weight: FontWeight::SEMIBOLD,
                ..gpui::font(horizon_theme::glass::FONT)
            };
            font.features = features;
            let runs = [TextRun {
                len: text.len(),
                font,
                ..Default::default()
            }];
            shaper
                .shape_line(SharedString::from(text), px(16.), &runs, None)
                .width
        };

        let prop_ones = width_for("1111%", FontFeatures::default());
        let prop_eights = width_for("8888%", FontFeatures::default());
        assert!(
            prop_ones < prop_eights,
            "expected proportional '1111%' ({prop_ones:?}) < '8888%' ({prop_eights:?})"
        );

        let tab_ones = width_for("1111%", tabular_nums());
        let tab_eights = width_for("8888%", tabular_nums());
        assert!(
            (tab_ones - tab_eights).abs() < px(0.1),
            "expected tabular '1111%' ({tab_ones:?}) == '8888%' ({tab_eights:?})"
        );
    }

    #[test]
    fn tabular_numbers_equalize_digit_widths_on_platform_text_system() {
        if cfg!(target_os = "windows") {
            std::thread::spawn(verify_shaping).join().unwrap();
        } else {
            verify_shaping();
        }
    }
}

#[cfg(test)]
mod rounded_clip_tests {
    use super::*;
    use crate::{blocks, profile_heads, progress_bar, Theme};
    use gpui::{Context, Render, TestAppContext};

    struct Shown(fn(&Theme) -> Div);

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            set_on(true);
            (self.0)(&Theme::for_appearance(
                horizon_launcher::backend::Appearance::Dark,
                Default::default(),
                gpui::WindowAppearance::Dark,
            ))
            .size_full()
        }
    }

    /// How many groups GPUI hands its renderer to clip along a curve when `build` is drawn.
    fn curved_clips(cx: &mut TestAppContext, build: fn(&Theme) -> Div) -> usize {
        let (_, cx) = cx.add_window_view(|_, _| Shown(build));
        cx.run_until_parked();
        cx.update(|window, _| {
            let scene = window.painted_scene();
            assert!(!scene.quads.is_empty() || !scene.layers.frames.is_empty());
            // A scroll layer has a tile size; a curved clip's group has none.
            let groups = scene.layers.frames.iter();
            groups.filter(|frame| frame.tile_size == 0).count()
        })
    }

    #[gpui::test]
    fn a_rounded_box_that_hides_overflow_is_clipped_along_its_curve(cx: &mut TestAppContext) {
        let clips = curved_clips(cx, |_| {
            let inside = div().size(px(20.)).bg(gpui::white());
            div().child(
                div()
                    .size(px(40.))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .child(inside),
            )
        });
        assert_eq!(clips, 1);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn button_faces_match_their_hit_targets(cx: &mut TestAppContext) {
        let (_, visual) = cx.add_window_view(|_, _| {
            Shown(|t| {
                let action = |id: &'static str| {
                    button(id.into(), "Action".into(), Kind::Secondary, t)
                        .debug_selector(move || id.into())
                };
                div()
                    .flex()
                    .items_start()
                    .child(action("compact").h(px(28.)))
                    .child(action("small").h(px(32.)))
                    .child(action("standard"))
                    .child(action("large").h(px(44.)))
            })
        });
        visual.run_until_parked();
        for (id, face_id, height) in [
            ("compact", "compact-face", 28.),
            ("small", "small-face", 32.),
            ("standard", "standard-face", 38.),
            ("large", "large-face", 44.),
        ] {
            let target = visual.debug_bounds(id).unwrap();
            let face = visual.debug_bounds(face_id).unwrap();
            assert_eq!(target.size.height, px(height));
            assert_eq!(face.size.height, target.size.height, "{id}");
        }
    }

    #[gpui::test]
    fn controls_never_need_a_curved_clip(cx: &mut TestAppContext) {
        let clips = curved_clips(cx, |t| {
            let heads = profile_heads::Heads::default();
            let on = SharedString::from("clip-hovered");
            div()
                .child(button(on.clone(), "Play".into(), Kind::Primary, t))
                .child(progress_button("clip-some", "Installing", Some(0.4), 36.))
                .child(progress_button("clip-none", "Installing", None, 36.))
                .child(bar(0.01, look().accent_soft))
                .child(progress_bar(Some((0.2, 0.4)), t))
                .child(blocks::slot(None, "Sodium", 40., 8., t))
                .child(heads.draw(None, 26., 7., 1., t))
                .child(
                    div()
                        .relative()
                        .size(px(40.))
                        .cut_straight()
                        .rounded(px(14.))
                        .child(filled(14., 0.5, gpui::white()))
                        .child(band(14., 0.2, 0.55, gpui::white())),
                )
        });
        assert_eq!(clips, 0);
    }

    #[test]
    fn rounded_rows_stay_inside_the_corners() {
        let bounds =
            gpui::Bounds::new(gpui::point(px(10.), px(20.)), gpui::size(px(100.), px(40.)));
        let rows = rounded_rows(bounds, px(14.), 1.);
        let area: f32 = rows
            .iter()
            .map(|r| f32::from(r.size.width) * f32::from(r.size.height))
            .sum();
        // The box less its four corners, each a square less a quarter circle.
        let expected = 4000. - (4. - std::f32::consts::PI) * 14. * 14.;
        assert!((area - expected).abs() < 4., "{area} for {expected}");
        assert!(rows.iter().all(|r| bounds.intersect(r) == *r));
    }
}

#[cfg(test)]
mod row_focus_tests {
    use super::*;
    use gpui::{Context, FocusHandle, Render, TestAppContext};

    struct Rows {
        before: Option<FocusHandle>,
        after: Option<FocusHandle>,
        t: Theme,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let before = self
                .before
                .get_or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
                .clone();
            let after = self
                .after
                .get_or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
                .clone();
            div()
                .child(
                    div()
                        .id("before")
                        .track_focus(&before)
                        .tab_index(0)
                        .tab_stop(true)
                        .size(px(20.)),
                )
                .child(list_row_static("static-row", false, |_, _, _| {}, &self.t))
                .child(
                    div()
                        .id("after")
                        .track_focus(&after)
                        .tab_index(0)
                        .tab_stop(true)
                        .size(px(20.)),
                )
        }
    }

    #[gpui::test]
    fn an_eleventh_choice_scrolls_instead_of_squeezing_the_first_ten(cx: &mut TestAppContext) {
        struct Menu(gpui::ScrollHandle);

        impl Render for Menu {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let t = Theme::for_appearance(
                    horizon_launcher::backend::Appearance::Dark,
                    Default::default(),
                    gpui::WindowAppearance::Dark,
                );
                div()
                    .id("choices")
                    .flex()
                    .flex_col()
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .track_scroll(&self.0)
                    .children(
                        (0..11).map(|i| pick_row(format!("choice-{i}"), "English", false, &t)),
                    )
            }
        }

        let scroll = gpui::ScrollHandle::new();
        let (_, visual) = cx.add_window_view(|_, _| Menu(scroll.clone()));
        visual.run_until_parked();
        assert_eq!(scroll.max_offset().y, px(36.));
    }

    #[gpui::test]
    fn a_static_list_row_is_not_a_tab_stop(cx: &mut TestAppContext) {
        let t = Theme::for_appearance(
            horizon_launcher::backend::Appearance::Dark,
            Default::default(),
            gpui::WindowAppearance::Dark,
        );
        let (view, visual) = cx.add_window_view(|_, _| Rows {
            before: None,
            after: None,
            t,
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            let before = view.read(cx).before.clone().unwrap();
            let after = view.read(cx).after.clone().unwrap();
            window.focus(&before, cx);
            window.focus_next(cx);
            assert!(
                after.is_focused(window),
                "Tab must skip the static row and reach the next control"
            );
        });
    }
}
