//! The glass look's plates (`.hzl-glass` and `.hzl-float` in the mockup): the scene behind,
//! blurred and saturated, under a little white and the accent's dark violet, with round corners.
//!
//! GPUI has no backdrop filter, but nothing sits under a plate except the scene (`scene.rs`), so
//! each plate paints the matching piece of the scene's blurred copy ([`scene::Backdrop`]) with its
//! own corners, its tint mixed in. The pieces are small images (a texel per 4 logical pixels: a
//! 24 px blur has nothing finer), kept while the pages that drew them may still be on screen.
use crate::scene::{Backdrop, Model};
use gpui::{
    canvas, div, prelude::*, px, rgb, AnyElement, Bounds, Corners, Div, Pixels, RenderImage, Size,
    Window,
};
use horizon_theme::glass::Glass;
use horizon_theme::night::Night;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Logical pixels per texel of a plate's piece of backdrop.
const PIECE: f32 = 4.;

/// A plate's kind: `.hzl-glass` (panels, the sidebar, dialogs) or `.hzl-float` (menus and
/// popovers: twice the blur, darker).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Glass,
    Float,
}

/// A piece's place and size, its kind, the backdrop's generation, and its shape: 0 for a plate,
/// else the device scale (×100) of a fillet's piece.
type Key = (i32, i32, i32, i32, Kind, u32, u32);

/// What a painted sky's blurred copy was made for: the night, the window's size and the blur.
type SkyKey = (Night, (i32, i32), f32);

struct Pieces {
    backdrop: Option<Backdrop>,
    /// A painted theme's own sky, blurred ([`frost_sky`]): its plates read this, not the scene.
    sky: Option<(SkyKey, Backdrop)>,
    /// A blur of it being made off the main thread ([`frost_sky_later`]).
    pending: Option<SkyKey>,
    look: Glass,
    /// Bumped when the backdrop or the look changes: older pieces are thrown away.
    generation: u32,
    /// Bumped each time the launcher's pages are built: a piece last painted two builds ago is
    /// on no frame any more (GPUI Fast copies a view's last frame, never an older one).
    build: u64,
    pieces: HashMap<Key, (Arc<RenderImage>, u64)>,
    /// Images waiting for a frame that repaints content before they are dropped from the atlas.
    retired: Vec<Arc<RenderImage>>,
    /// Set by [`content_paint_ack`] / [`mark_content_painted`] when content actually paints: GPUI
    /// Fast skips paint when it composites a cached scroll layer, so on those frames retiring an
    /// image would free a tile the layer still draws.
    painted: bool,
    /// The light appearance: plates are white at [`LIGHT_GLASS`] or [`LIGHT_FLOAT`] over the dawn
    /// sky, which has no blurred copy.
    light: bool,
    /// Performance mode: plates are a solid colour instead of glass over the scene, so nothing
    /// is blurred, tinted or sampled.
    plain: bool,
    /// Solid plates' 1 px edge (an OLED theme's), opaque.
    edge: Option<u32>,
    /// Full-window backdrop images baked once per window size/look/generation.
    full_glass: Option<Arc<RenderImage>>,
    full_float: Option<Arc<RenderImage>>,
    full_size: (f32, f32),
    full_generation: u32,
}

/// How much white a light plate takes, and a light menu's.
const LIGHT_GLASS: f32 = 0.84;
const LIGHT_FLOAT: f32 = 0.94;

thread_local! {
    static PIECES: RefCell<Pieces> = RefCell::new(Pieces {
        backdrop: None,
        sky: None,
        pending: None,
        look: Glass::default_look(),
        generation: 0,
        build: 0,
        pieces: HashMap::new(),
        retired: Vec::new(),
        painted: false,
        light: false,
        plain: false,
        edge: None,
        full_glass: None,
        full_float: None,
        full_size: (0., 0.),
        full_generation: 0,
    });
}

/// Performance mode's plates, and an OLED theme's: solid, with no glass behind them, and the
/// theme's edge around them if it has one.
pub fn set_plain(plain: bool, edge: Option<u32>) {
    PIECES.with_borrow_mut(|p| {
        if p.plain != plain || p.edge != edge {
            p.plain = plain;
            p.edge = edge;
            p.generation += 1;
        }
    });
}

/// A solid plate's fill: the look's plate in the dark, white at a light plate's opacity in the
/// light (the dark plate under the light look's dark text did not read).
fn solid_fill(p: &Pieces, kind: Kind) -> gpui::Hsla {
    if p.light {
        let a = if kind == Kind::Float {
            LIGHT_FLOAT
        } else {
            LIGHT_GLASS
        };
        gpui::white().opacity(a)
    } else {
        rgb(p.look.plate).into()
    }
}

impl Pieces {
    /// Plates drawn as a plain fill: the light look's, and performance mode's or an OLED theme's
    /// (`plain`), unless the look frosts its own painted sky (Taiga's light one too).
    fn solid(&self) -> bool {
        (self.light || self.plain) && !self.look.own_sky
    }

    /// Plates drawn as the light look's flat white pieces.
    fn flat_light(&self) -> bool {
        self.light && !self.look.own_sky
    }

    /// The blurred picture plates sample: the painted sky's for a look that frosts it, else the
    /// scene's.
    fn source(&self) -> Option<&Backdrop> {
        if self.look.own_sky {
            self.sky.as_ref().map(|(_, b)| b)
        } else {
            self.backdrop.as_ref()
        }
    }
}

/// A painted theme's sky, blurred for its plates, as the scene's is: made again only when the
/// night, the window's size (`w` × `h` logical pixels) or the blur changes, never per frame.
/// `texels` gives the sky's still parts: colours, columns, rows and logical pixels per texel.
pub fn frost_sky(
    night: &Night,
    (w, h): (f32, f32),
    texels: impl FnOnce() -> (Vec<[f64; 3]>, usize, usize, f32),
) {
    PIECES.with_borrow_mut(|p| {
        if !p.look.own_sky {
            return;
        }
        let key = (*night, (w.round() as i32, h.round() as i32), p.look.blur);
        if p.sky.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        p.sky = Some((key, blur_sky(key, texels)));
        p.generation += 1;
    });
}

fn blur_sky(key: SkyKey, texels: impl FnOnce() -> (Vec<[f64; 3]>, usize, usize, f32)) -> Backdrop {
    let (base, cols, rows, unit) = texels();
    Backdrop::from_texels(&base, cols, rows, f64::from(unit), f64::from(key.2), false)
}

/// A painted sky's blur made off the main thread, to hand to [`frost_done`].
pub struct Frosted(SkyKey, Backdrop);

/// [`frost_sky`] for a window that keeps drawing meanwhile: the first blur is made here (plates
/// have nothing to frost before it), a later one (a new blur, size or theme) is returned to run
/// on a worker while the plates keep the last one. One at a time: asked again while one runs,
/// it returns nothing, and the next frame after [`frost_done`] asks for the latest.
pub fn frost_sky_later(
    night: &Night,
    (w, h): (f32, f32),
    texels: impl FnOnce() -> (Vec<[f64; 3]>, usize, usize, f32) + Send + 'static,
) -> Option<impl FnOnce() -> Frosted + Send + 'static> {
    PIECES.with_borrow_mut(|p| {
        if !p.look.own_sky {
            return None;
        }
        let key = (*night, (w.round() as i32, h.round() as i32), p.look.blur);
        if p.sky.as_ref().is_some_and(|(k, _)| *k == key) || p.pending.is_some() {
            return None;
        }
        if p.sky.is_none() {
            p.sky = Some((key, blur_sky(key, texels)));
            p.generation += 1;
            return None;
        }
        p.pending = Some(key);
        Some(move || Frosted(key, blur_sky(key, texels)))
    })
}

/// A blur from [`frost_sky_later`] is ready: the plates take it (unless the look stopped
/// frosting its own sky meanwhile).
pub fn frost_done(Frosted(key, backdrop): Frosted) {
    PIECES.with_borrow_mut(|p| {
        p.pending = None;
        if p.look.own_sky {
            p.sky = Some((key, backdrop));
            p.generation += 1;
        }
    });
}

/// The scene was built again (a new window size or tint), or the blur changed: plates take
/// their pieces from this backdrop.
/// How far below the top bar the pages' scroll area starts, so what scrolls up stops short of the
/// bar instead of running into it. The pages' heads hold that much less above their titles, so
/// nothing moves at rest.
pub const CONTENT_INSET: f32 = 14.;

pub fn set_backdrop(model: &Model, tint: Option<u32>, blur: f32, fast: bool) {
    let backdrop = Backdrop::new(model, blur as f64, fast);
    put_backdrop(backdrop, tint);
}

/// The plates' backdrop blurred from `model`, made apart (on a worker) for [`put_backdrop`].
pub fn blur_backdrop(model: &Model, blur: f32) -> Backdrop {
    Backdrop::new(model, blur as f64, false)
}

/// Plates take `backdrop` from now on, in the accent's `tint`.
pub fn put_backdrop(mut backdrop: Backdrop, tint: Option<u32>) {
    backdrop.set_tint(tint);
    PIECES.with_borrow_mut(|p| {
        p.backdrop = Some(backdrop);
        p.generation += 1;
    });
}

/// The accent's tint changed (the window and the blur did not): the backdrop is tinted as its
/// pieces are read, so they are painted again, and nothing is blurred.
pub fn set_backdrop_tint(tint: Option<u32>) {
    PIECES.with_borrow_mut(|p| {
        if let Some(backdrop) = p.backdrop.as_mut() {
            if backdrop.set_tint(tint) {
                p.generation += 1;
            }
        }
    });
}

/// The player's accent (and so the plates' tint) changed: pieces are painted again.
pub fn set_look(look: Glass) {
    PIECES.with_borrow_mut(|p| {
        if p.look != look {
            if !look.own_sky {
                p.sky = None;
            }
            p.look = look;
            p.generation += 1;
        }
    });
}

/// The appearance changed between light and dark: pieces are painted again.
pub fn set_light(light: bool) {
    PIECES.with_borrow_mut(|p| {
        if p.light != light {
            p.light = light;
            p.generation += 1;
        }
    });
}

/// A light piece's texel: white at the plate's opacity, `shape` of it covered.
fn light_texel(kind: Kind, shape: f32) -> image::Rgba<u8> {
    let a = if kind == Kind::Float {
        LIGHT_FLOAT
    } else {
        LIGHT_GLASS
    };
    image::Rgba([255, 255, 255, (a * shape * 255.).round() as u8])
}

/// The launcher's pages are being built: pieces nothing drew in the last build are freed (call
/// at the start of the launcher's render). Returns whether the previous frame painted content,
/// so callers can defer their own atlas free on a frame that only composited a cached layer.
pub fn begin_build(window: &mut Window) -> bool {
    let (painted, retired) = PIECES.with_borrow_mut(|p| {
        let painted = p.painted;
        (painted, take_retired(p).unwrap_or_default())
    });
    for image in retired {
        let _ = window.drop_image(image);
    }
    painted
}

/// Records that this frame painted content rather than only replaying cached layers.
/// Called from [`content_paint_ack`] so atlas cleanup only runs after a frame that actually
/// painted content (not just static chrome plates or cached scroll-layer replays).
pub fn mark_content_painted() {
    PIECES.with_borrow_mut(|p| p.painted = true);
}

/// Pieces nothing drew in the last build, plus full images retired while painting, but only on a
/// frame that painted: a scroll-only frame's cached layer can still replay draws that reference
/// their atlas tiles (#23953).
fn take_retired(p: &mut Pieces) -> Option<Vec<Arc<RenderImage>>> {
    if !std::mem::take(&mut p.painted) {
        return None;
    }
    p.build += 1;
    let (build, generation) = (p.build, p.generation);
    let stale: Vec<Key> = p
        .pieces
        .iter()
        .filter(|(k, (_, used))| k.5 != generation || *used + 1 < build)
        .map(|(k, _)| *k)
        .collect();
    for k in stale {
        if let Some((image, _)) = p.pieces.remove(&k) {
            p.retired.push(image);
        }
    }
    Some(std::mem::take(&mut p.retired))
}

/// A plate's backdrop with its corners: put it first inside a `relative` element, the content
/// after it. In performance mode it is a solid colour: no backdrop, no glass.
pub fn backdrop(kind: Kind, radius: f32) -> AnyElement {
    // The light look's plates are flat white with no blur: a plain fill draws them exactly (its
    // image pieces came out missing, the sky showing through the panels).
    let plain = PIECES.with_borrow(|p| p.solid().then(|| solid_fill(p, kind)));
    if let Some(colour) = plain {
        return div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(radius))
            .bg(colour)
            .into_any_element();
    }
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(bounds, kind, Corners::all(px(radius)), window),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// How far a section's corners round at most: sections are grounded in the pane, not cards
/// floating over it.
pub const SECTION_RADIUS: f32 = 10.;

/// The frame's fill: the top bar and the rail, solid along the window's top and left edges (the
/// look's plate in the dark, a light plate's white in the light).
pub fn frame_fill() -> gpui::Hsla {
    PIECES.with_borrow(|p| solid_fill(p, Kind::Glass))
}

/// A section's ground on the scene: the frame's colour, all but opaque, so the scene's shapes
/// don't show through the controls on it (they read as a second layer fighting the first).
/// Flat: no blur.
fn section_ground() -> gpui::Hsla {
    PIECES.with_borrow(|p| {
        if p.light {
            gpui::white().opacity(0.94)
        } else {
            gpui::Hsla::from(rgb(p.look.plate)).opacity(0.95)
        }
    })
}

/// A no-op paint marker: place inside content so a frame that paints that content acknowledges it,
/// including non-glass themes. Cached scroll-layer replay skips paint, so this stays silent then.
pub fn content_paint_ack() -> impl IntoElement {
    canvas(|_, _, _| {}, |_, (), _, _| mark_content_painted())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

/// How round the page's corner is where it meets the frame.
pub const FRAME_RADIUS: f32 = 16.;

/// The frame's inside corner, where the top bar meets the rail: the frame's colour filling the
/// square of [`FRAME_RADIUS`] outside a quarter circle, so the page's corner is round instead of
/// cut square. Put it, absolute, at the page's top-left.
pub fn fillet() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, (), window, _| {
            let r = f32::from(bounds.size.width.min(bounds.size.height));
            if r <= 0. {
                return;
            }
            let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let at = |dx: f32, dy: f32| gpui::point(px(x + dx), px(y + dy));
            // A fan from the corner through the arc, centred r in from it.
            let mut path = gpui::Path::new(at(0., 0.));
            const STEPS: usize = 16;
            for i in 0..=STEPS {
                let a = std::f32::consts::FRAC_PI_2 * i as f32 / STEPS as f32;
                path.line_to(at(r - r * a.sin(), r - r * a.cos()));
            }
            window.paint_path(path, frame_fill());
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size(px(FRAME_RADIUS))
}

/// A `relative` div for a section of the page: a flat ground over the scene
/// ([`section_ground`]), its corners at most [`SECTION_RADIUS`]. No outline, no shadow and no
/// blur, so it lies in the page rather than floating over it.
pub fn plate(radius: f32) -> Div {
    let r = radius.min(SECTION_RADIUS);
    div().relative().rounded(px(r)).bg(section_ground())
}

/// A `relative` div on the glass itself with `radius` corners: the pane under the launcher, the
/// rail, and what floats over the page (popovers, dialogs). No outline.
pub fn glass_plate(radius: f32) -> Div {
    div()
        .relative()
        .rounded(px(radius))
        .child(backdrop(Kind::Glass, radius))
}

/// The same for a menu or popover.
pub fn float(radius: f32) -> Div {
    div()
        .relative()
        .rounded(px(radius))
        .child(backdrop(Kind::Float, radius))
}

fn build_dark_full_image(
    backdrop: &Backdrop,
    look: &Glass,
    kind: Kind,
    vw: f32,
    vh: f32,
) -> Arc<RenderImage> {
    let (cols, rows) = texels(vw, vh);
    let tint = [16, 8, 0].map(|s| ((look.plate >> s) & 255) as f32 / 255.);
    let a = look.plate_alpha;
    let float = kind == Kind::Float;

    let mut buf = image::RgbaImage::new(cols + 2, rows + 2);
    for (row, line) in buf.rows_mut().enumerate() {
        let y = (row as f32 - 0.5) * vh / rows as f32;
        for (col, p) in line.enumerate() {
            let x = (col as f32 - 0.5) * vw / cols as f32;
            let c = backdrop.at(float, x as f64, y as f64);
            let mixed = [0, 1, 2].map(|i| ((tint[i] * a + c[i] * (1. - a)) * 255.).round() as u8);
            // BGRA, opaque.
            *p = image::Rgba([mixed[2], mixed[1], mixed[0], 255]);
        }
    }

    Arc::new(RenderImage::new([image::Frame::new(buf)]))
}

fn paint(bounds: Bounds<Pixels>, kind: Kind, corners: Corners<Pixels>, window: &mut Window) {
    // Solid plates need no backdrop (an OLED theme draws none): a plain quad.
    let plain = PIECES.with_borrow(|p| p.solid().then(|| solid_fill(p, kind)));
    if let Some(colour) = plain {
        window.paint_quad(gpui::fill(bounds, colour).corner_radii(corners));
        return;
    }
    let viewport = window.viewport_size();
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    if vw <= 0. || vh <= 0. {
        return;
    }

    let (cols, rows) = texels(vw, vh);
    let (tx, ty) = (vw / cols as f32, vh / rows as f32);
    let outer = Bounds::new(
        gpui::point(-px(tx), -px(ty)),
        viewport + gpui::size(px(tx * 2.), px(ty * 2.)),
    );

    let (image, image_bounds) = PIECES.with_borrow_mut(|p| {
        let light = p.flat_light();
        if !light && p.source().is_none() {
            return (None, bounds);
        }

        if p.full_generation != p.generation || p.full_size != (vw, vh) {
            if let Some(old) = p.full_glass.take() {
                p.retired.push(old);
            }
            if let Some(old) = p.full_float.take() {
                p.retired.push(old);
            }
            p.full_generation = p.generation;
            p.full_size = (vw, vh);
        }

        let missing = match kind {
            Kind::Glass => p.full_glass.is_none(),
            Kind::Float => p.full_float.is_none(),
        };
        if missing {
            let made = if light {
                let buf = image::RgbaImage::from_pixel(2, 2, light_texel(kind, 1.));
                Arc::new(RenderImage::new([image::Frame::new(buf)]))
            } else if let Some(backdrop) = p.source() {
                build_dark_full_image(backdrop, &p.look, kind, vw, vh)
            } else {
                return (None, bounds);
            };
            match kind {
                Kind::Glass => p.full_glass = Some(made),
                Kind::Float => p.full_float = Some(made),
            }
        }
        let image = match kind {
            Kind::Glass => p.full_glass.clone(),
            Kind::Float => p.full_float.clone(),
        };

        let img_bounds = if light { bounds } else { outer };
        (image, img_bounds)
    });

    if let Some(image) = image {
        let _ = window.paint_image(bounds, image_bounds, corners, image, 0, false);
    }
}

/// The tabbed panel's ground: one flat section under the tab strip and the panel together, as
/// [`plate`] draws, its corners at [`SECTION_RADIUS`].
pub fn tabbed() -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(SECTION_RADIUS))
        .bg(section_ground())
}

/// Records the size of the element it sits in (absolute, filling it).
pub fn measure(into: Rc<Cell<Option<Size<Pixels>>>>) -> impl IntoElement {
    canvas(
        move |bounds, _, _| into.set(Some(bounds.size)),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// How many texels a piece `w` × `h` logical pixels has across and down.
fn texels(w: f32, h: f32) -> (u32, u32) {
    (
        (w / PIECE).ceil().max(1.) as u32,
        (h / PIECE).ceil().max(1.) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation() -> u32 {
        PIECES.with_borrow(|p| p.generation)
    }

    /// A painted sky is blurred once per night, window size and blur, never per frame; a look
    /// that does not frost its own sky makes none and keeps none.
    #[test]
    fn a_painted_sky_is_blurred_only_when_it_changes() {
        let mut look = Glass::default_look();
        look.own_sky = true;
        set_light(false);
        set_plain(true, None);
        set_look(look);
        let night = horizon_theme::night::NIGHT;
        let made = Cell::new(0);
        let texels = || {
            made.set(made.get() + 1);
            (vec![[0.5; 3]; 4 * 3], 4, 3, 4.)
        };
        frost_sky(&night, (16., 12.), texels);
        let g = generation();
        frost_sky(&night, (16., 12.), texels);
        assert_eq!((made.get(), generation()), (1, g), "same frame again");
        // Plates frost it although performance-mode's `plain` is set: the look decides.
        assert!(PIECES.with_borrow(|p| !p.solid() && p.source().is_some()));
        frost_sky(&night, (20., 12.), texels);
        assert_eq!(made.get(), 2, "new size");
        look.blur = 40.;
        set_look(look);
        frost_sky(&night, (20., 12.), texels);
        assert_eq!(made.get(), 3, "new blur");
        // Later: a new blur is made apart and taken when done; one at a time.
        look.blur = 10.;
        set_look(look);
        let job = frost_sky_later(&night, (20., 12.), || (vec![[0.5; 3]; 4 * 3], 4, 3, 4.))
            .expect("a new blur to make");
        assert!(frost_sky_later(&night, (20., 12.), || unreachable!()).is_none());
        let g = generation();
        frost_done(job());
        assert!(generation() > g);
        assert!(frost_sky_later(&night, (20., 12.), || unreachable!()).is_none());
        look.own_sky = false;
        set_look(look);
        frost_sky(&night, (20., 12.), texels);
        assert_eq!(made.get(), 3, "no painted sky");
        assert!(PIECES.with_borrow(|p| p.solid() && p.sky.is_none()));
    }

    /// A scroll-only frame must not free atlas images a cached scroll layer can still replay;
    /// the first frame that paints again does (#23953).
    #[test]
    fn retired_images_wait_for_a_painted_frame() {
        let image = || {
            Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(2, 2),
            )]))
        };
        let piece = image();
        let full = image();
        PIECES.with_borrow_mut(|p| {
            p.pieces.clear();
            p.retired.clear();
            p.painted = false;
            p.build = 1;
            let key = (1, 1, 8, 8, Kind::Glass, p.generation, 0);
            p.pieces.insert(key, (piece.clone(), 0));
            p.retired.push(full.clone());
        });

        // Composited frames: nothing retired, the cached layer's tiles stay alive.
        for _ in 0..2 {
            assert!(PIECES.with_borrow_mut(|p| take_retired(p).is_none()));
            assert_eq!(PIECES.with_borrow(|p| p.retired.len()), 1);
            assert_eq!(PIECES.with_borrow(|p| p.pieces.len()), 1);
        }

        // The first frame that painted frees both the unused piece and the full image.
        PIECES.with_borrow_mut(|p| p.painted = true);
        let retired = PIECES.with_borrow_mut(take_retired).unwrap();
        assert_eq!(retired.len(), 2);
        assert!(PIECES.with_borrow(|p| p.pieces.is_empty() && p.retired.is_empty()));
    }

    /// A plate painting without a content-paint ack must not open the retirement gate.
    /// Static/non-scrolled plates (sidebar rail, topbar) can paint on cached-content frames.
    #[test]
    fn plate_paint_without_ack_does_not_free_retired_images() {
        let image = || {
            Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(2, 2),
            )]))
        };
        let piece = image();
        let full = image();
        PIECES.with_borrow_mut(|p| {
            p.pieces.clear();
            p.retired.clear();
            p.painted = false;
            p.build = 1;
            let key = (1, 1, 8, 8, Kind::Glass, p.generation, 0);
            p.pieces.insert(key, (piece.clone(), 0));
            p.retired.push(full.clone());
        });

        // Building plates and backdrops must not acknowledge content paint.
        let _ = (plate(8.), glass_plate(8.), float(8.));

        assert!(!PIECES.with_borrow(|p| p.painted));
        assert!(PIECES.with_borrow_mut(|p| take_retired(p).is_none()));
        assert_eq!(PIECES.with_borrow(|p| p.retired.len()), 1);
        assert_eq!(PIECES.with_borrow(|p| p.pieces.len()), 1);

        // A real content paint ack still releases retired atlas images.
        mark_content_painted();
        let retired = PIECES.with_borrow_mut(take_retired).unwrap();
        assert_eq!(retired.len(), 2);
        assert!(PIECES.with_borrow(|p| p.pieces.is_empty() && p.retired.is_empty()));
    }
}
