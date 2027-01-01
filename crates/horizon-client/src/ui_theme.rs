//! The design system's widgets drawn in the game: palette, type scale, radii,
//! control sizes and fonts from `menu_style`, given at startup (in the official
//! game `crates/horizon-theme`, `docs/design-system.md`). Every menu is vanilla's (`ui`); what is left
//! here draws Horizon's own overlays that vanilla has no screen for: the
//! on-screen keyboard a controller types with (`osk`), plus the
//! `horizon.txt` preferences.
//!
//! Build a [`Ui`] over the frame's `HudBatch` with [`Ui::new`], lay out in dp
//! (the launcher's logical pixels) and give every interactive widget a stable
//! `id`. Clicks run the same layout with [`Ui::dry`] and read [`Ui::hit`]: one
//! function draws and hit-tests, so they never disagree.
use crate::hud::{HudAtlas, HudBatch, Rect};
use ab_glyph::{Font as _, FontRef, PxScale, ScaleFont as _};
use std::{cell::RefCell, collections::HashMap, path::Path};

/// A Horizon-only preference from `horizon.txt` beside `options.txt`
/// (`key:value` lines), so vanilla's options file stays exactly as vanilla
/// writes it.
pub fn preference(dir: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("horizon.txt")).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}
/// Set (or with None remove) one preference, keeping the others.
pub(crate) fn set_preference(dir: &Path, key: &str, value: Option<&str>) {
    let path = dir.join("horizon.txt");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| l.split_once(':').is_none_or(|(k, _)| k.trim() != key))
        .map(str::to_owned)
        .collect();
    if let Some(v) = value {
        lines.push(format!("{key}:{v}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    let _ = horizon_core::settings_file::write(&path, &out);
}

/// The overlays' palette (`menu_style`) in the HUD's colour encoding, plus the
/// translucent plates the overlays draw over the game.
pub(crate) mod color {
    use horizon_client_render::menu_style::{self, OverlayColours};
    pub use menu_style::hud_colour as hex;
    fn p() -> &'static OverlayColours {
        &menu_style::get().overlay
    }
    /// The page, under every veil.
    pub fn bg() -> u32 {
        hex(p().page, 255)
    }
    /// Hover plates, secondary buttons, fields, the segmented track: the
    /// dark palette's soft plate, as ink over the veil so the plates read the
    /// same over any backdrop (over the page colour they are `plate_soft`).
    pub fn raised() -> u32 {
        hex(p().ink, 20)
    }
    /// Pressed plates and a switch that is off (`plate`, the same way).
    pub fn hover() -> u32 {
        hex(p().ink, 36)
    }
    /// One-pixel rules between rows, slider tracks.
    pub fn border() -> u32 {
        hex(p().rule, 255)
    }
    /// Text and selection (`ink`).
    pub fn text() -> u32 {
        hex(p().ink, 255)
    }
    /// Values and secondary text (`ink_soft`).
    pub fn muted() -> u32 {
        hex(p().ink_soft, 255)
    }
    pub fn accent() -> u32 {
        hex(p().accent, 255)
    }
    pub fn on_accent() -> u32 {
        hex(p().on_accent, 255)
    }
    pub(crate) fn with_alpha(c: u32, a: f32) -> u32 {
        let base = (c >> 24) as f32;
        (c & 0x00ff_ffff) | ((base * a.clamp(0.0, 1.0)).round() as u32) << 24
    }
}

/// The type scale and shapes (`menu_style`), in dp.
pub(crate) fn sizes() -> &'static horizon_client_render::menu_style::Sizes {
    &horizon_client_render::menu_style::get().sizes
}
pub(crate) fn small() -> f32 {
    sizes().caption
}
pub(crate) fn body() -> f32 {
    sizes().label
}
/// The boot screen's wordmark (`display`) and console lines (`micro`).
fn display() -> f32 {
    sizes().display
}
fn micro() -> f32 {
    sizes().micro
}
/// Fields; plates (hover rows, selection).
pub(crate) fn radius() -> f32 {
    sizes().radius
}
pub(crate) fn radius_plate() -> f32 {
    sizes().radius_plate
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Face {
    Regular,
    Medium,
    /// The wordmark and page titles (the design system's 500).
    SemiBold,
    /// Counts, timestamps and the boot screen's console lines.
    Mono,
}
#[cfg(not(test))]
const TEST_FONTS: Option<horizon_client_render::menu_style::Fonts> = None;
#[cfg(test)]
const TEST_FONTS: Option<horizon_client_render::menu_style::Fonts> =
    Some(horizon_client_render::menu_style::Fonts {
        regular: horizon_theme::fonts::GEIST_REGULAR,
        medium: horizon_theme::fonts::GEIST_MEDIUM,
        semibold: horizon_theme::fonts::GEIST_SEMIBOLD,
        mono: horizon_theme::fonts::GEIST_MONO,
    });
struct Fonts {
    faces: [FontRef<'static>; 4],
}
impl Fonts {
    /// The faces given in `menu_style`; none given, none (unit tests take the design system's).
    fn load() -> Option<Self> {
        let given = horizon_client_render::menu_style::get()
            .fonts
            .or(TEST_FONTS)?;
        let f = |b: &'static [u8]| FontRef::try_from_slice(b).expect("given font");
        Some(Self {
            faces: [
                f(given.regular),
                f(given.medium),
                f(given.semibold),
                f(given.mono),
            ],
        })
    }
    fn face(&self, f: Face) -> &FontRef<'static> {
        &self.faces[f as usize]
    }
    /// The ab_glyph scale for an em size in pixels.
    fn scale(&self, f: Face, px: f32) -> PxScale {
        let font = self.face(f);
        let upem = font.units_per_em().unwrap_or(1000.0);
        PxScale::from(px * font.height_unscaled() / upem)
    }
}
/// `text` without its `§` formatting codes (`StringDecomposer.iterateFormatted`
/// skips the `§` and the character after it, a lone trailing `§` too).
pub(crate) fn unformatted(text: &str) -> impl Iterator<Item = char> + '_ {
    let mut chars = text.chars();
    std::iter::from_fn(move || {
        loop {
            match chars.next()? {
                '§' => {
                    chars.next();
                }
                ch => return Some(ch),
            }
        }
    })
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Glyph(Face, u16, u16),
    /// A quarter disc (`false`) or a 1px quarter ring of this radius in pixels.
    Corner(u16, bool),
}
#[derive(Clone, Copy)]
struct Cached {
    rect: Option<Rect>,
    /// Offset of the bitmap from the pen (glyphs) in pixels.
    left: f32,
    top: f32,
}
/// Glyphs and corner masks rasterized into the atlas region `horizon/ui-text`.
struct Cache {
    /// None: no fonts were given, and text comes from the pack's font (`pack_layout`).
    fonts: Option<Fonts>,
    entries: HashMap<Key, Cached>,
    shelf: (u32, u32, u32),
    pending: Vec<crate::font::Patch>,
    /// The atlas the entries were uploaded to (a new atlas starts over).
    atlas: usize,
}
thread_local! {
    static CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) };
}
/// Reloaded atlases can occupy the same address with empty run-time slots.
pub fn reset_atlas() {
    CACHE.with(|cache| *cache.borrow_mut() = None);
}
fn with_cache<R>(atlas: &HudAtlas, f: impl FnOnce(&mut Cache) -> R) -> R {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let id = atlas as *const HudAtlas as usize;
        let cache = c.get_or_insert_with(|| Cache {
            fonts: Fonts::load(),
            entries: HashMap::new(),
            shelf: (0, 0, 0),
            pending: Vec::new(),
            atlas: id,
        });
        if cache.atlas != id {
            cache.atlas = id;
            cache.entries.clear();
            cache.shelf = (0, 0, 0);
            cache.pending.clear();
        }
        f(cache)
    })
}
impl Cache {
    fn region(atlas: &HudAtlas) -> Option<Rect> {
        atlas.sprites.get("horizon/ui-text").copied()
    }
    /// Reserve `w x h` pixels; on overflow forget everything and start over.
    fn place(&mut self, atlas: &HudAtlas, w: u32, h: u32) -> Option<(u32, u32, Rect)> {
        let region = Self::region(atlas)?;
        let (mut x, mut y, mut row) = self.shelf;
        if x + w + 1 > region.w {
            x = 0;
            y += row + 1;
            row = 0;
        }
        if y + h > region.h || w > region.w {
            self.entries.clear();
            self.shelf = (0, 0, 0);
            return None;
        }
        self.shelf = (x + w + 1, y, row.max(h));
        Some((x, y, region))
    }
    fn upload(&mut self, atlas: &HudAtlas, w: u32, h: u32, alpha: &[f32]) -> Option<Rect> {
        let (x, y, region) = self.place(atlas, w, h)?;
        let (ax, ay) = (
            (region.u0 * atlas.width as f32).round() as u32 + x,
            (region.v0 * atlas.height as f32).round() as u32 + y,
        );
        let rgba = alpha
            .iter()
            .flat_map(|a| [255, 255, 255, (a.clamp(0.0, 1.0) * 255.0).round() as u8])
            .collect();
        self.pending.push(crate::font::Patch {
            x: ax,
            y: ay,
            width: w,
            height: h,
            rgba,
        });
        let (aw, ah) = (atlas.width as f32, atlas.height as f32);
        Some(Rect {
            u0: ax as f32 / aw,
            v0: ay as f32 / ah,
            u1: (ax + w) as f32 / aw,
            v1: (ay + h) as f32 / ah,
            w,
            h,
        })
    }
    fn glyph(&mut self, atlas: &HudAtlas, face: Face, id: ab_glyph::GlyphId, px: f32) -> Cached {
        let size = (px * 4.0).round() as u16;
        let key = Key::Glyph(face, id.0, size);
        if let Some(c) = self.entries.get(&key) {
            return *c;
        }
        let Some(fonts) = &self.fonts else {
            return Cached {
                rect: None,
                left: 0.0,
                top: 0.0,
            };
        };
        let scale = fonts.scale(face, f32::from(size) / 4.0);
        let glyph = id.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
        let made = match fonts.face(face).outline_glyph(glyph) {
            Some(outline) => {
                let b = outline.px_bounds();
                let (w, h) = (b.width() as u32, b.height() as u32);
                let mut alpha = vec![0.0; (w * h) as usize];
                outline.draw(|x, y, c| {
                    if x < w && y < h {
                        alpha[(y * w + x) as usize] = c;
                    }
                });
                // Light text on dark backgrounds reads thin: a gentle boost.
                for a in &mut alpha {
                    *a = a.powf(0.85);
                }
                Cached {
                    rect: self.upload(atlas, w, h, &alpha),
                    left: b.min.x,
                    top: b.min.y,
                }
            }
            None => Cached {
                rect: None,
                left: 0.0,
                top: 0.0,
            },
        };
        if made.rect.is_some() || made.left == 0.0 {
            self.entries.insert(key, made);
        }
        made
    }
    fn corner(&mut self, atlas: &HudAtlas, r: u16, ring: bool) -> Option<Rect> {
        let key = Key::Corner(r, ring);
        if let Some(c) = self.entries.get(&key) {
            return c.rect;
        }
        // The top-left quadrant of a circle centred at (r, r), 4x4 supersampled.
        let n = u32::from(r);
        let rf = f32::from(r);
        let mut alpha = vec![0.0; (n * n) as usize];
        for y in 0..n {
            for x in 0..n {
                let mut hits = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let px = x as f32 + (sx as f32 + 0.5) / 4.0;
                        let py = y as f32 + (sy as f32 + 0.5) / 4.0;
                        let d = ((px - rf).powi(2) + (py - rf).powi(2)).sqrt();
                        if d <= rf && (!ring || d >= rf - 1.0) {
                            hits += 1;
                        }
                    }
                }
                alpha[(y * n + x) as usize] = hits as f32 / 16.0;
            }
        }
        let rect = self.upload(atlas, n, n, &alpha);
        if rect.is_some() {
            self.entries.insert(
                key,
                Cached {
                    rect,
                    left: 0.0,
                    top: 0.0,
                },
            );
        }
        rect
    }
}

/// One frame of design-system drawing, in dp: the
/// launcher's logical pixels, scaled so the screen reads like the launcher's
/// 1040x700 window at any size.
pub struct Ui<'a> {
    pub atlas: &'a HudAtlas,
    pub batch: &'a mut HudBatch,
    /// The screen in dp.
    pub w: f32,
    pub h: f32,
    /// The cursor in dp.
    pub cursor: (f32, f32),
    /// Physical pixels per dp.
    pub density: f32,
    scale: f32,
}
/// Vanilla's line: the baseline sits this many font pixels below its top, and the line is
/// [`PACK_LINE`] tall.
const PACK_ASCENT: f32 = 7.0;
const PACK_LINE: f32 = 9.0;
/// A design-system size `px` sets a line about this much taller than itself.
const PACK_LINE_PER_PX: f32 = 1.2;
/// How many quarter pixels [`Ui::fit`] steps a proportional shrink down at most, for a size
/// that rounded up.
const FIT_STEPS: usize = 8;
/// The whole-pixel scale the pack's font is drawn at for text of `px` physical pixels: the
/// nearest to the line it would have in the design system's fonts.
fn pack_scale(px: f32) -> f32 {
    (px * PACK_LINE_PER_PX / PACK_LINE).round().max(1.0)
}
/// `text` laid out in the resource pack's own font, `px` physical pixels in size: what the
/// overlays draw when `menu_style` gives them no fonts (vanilla's look), so the on-screen
/// keyboard's keys keep their labels. Returns the advance and emits the glyph quads, as
/// `Ui::layout`.
fn pack_layout(
    atlas: &HudAtlas,
    density: f32,
    line: Option<f32>,
    px: f32,
    text: &str,
    mut emit: impl FnMut(f32, f32, f32, f32, Rect),
) -> f32 {
    let gui = pack_scale(px);
    let ascent = PACK_ASCENT * gui;
    let baseline = line.map(|l| ((l * density - PACK_LINE * gui) / 2.0 + ascent).round());
    let mut pen = 0.0;
    for ch in unformatted(text) {
        let g = atlas.font.glyph(ch);
        if let (Some(base), Some(rect)) = (baseline, g.rect) {
            emit(
                (pen + g.left * gui).round(),
                base + ((g.top - PACK_ASCENT) * gui).round(),
                (g.right - g.left) * gui,
                (g.bottom - g.top) * gui,
                rect,
            );
        }
        pen += g.advance * gui;
    }
    pen
}
/// The design-system dp geometry of a `width x height` GUI frame at `scale`:
/// physical pixels per dp, then the screen's width and height in dp.
pub fn dp_geometry(width: f32, height: f32, scale: f32) -> (f32, f32, f32) {
    let (pw, ph) = (width * scale, height * scale);
    let density = (pw / 1040.0).min(ph / 700.0).clamp(1.0, 4.0);
    (density, pw / density, ph / density)
}

impl<'a> Ui<'a> {
    /// `cursor` is in GUI pixels, like every screen's input.
    pub fn new(atlas: &'a HudAtlas, batch: &'a mut HudBatch, cursor: (f32, f32)) -> Self {
        let scale = batch.scale;
        let (density, w, h) = dp_geometry(batch.width, batch.height, scale);
        Self {
            atlas,
            w,
            h,
            cursor: (cursor.0 * scale / density, cursor.1 * scale / density),
            density,
            scale,
            batch,
        }
    }
    /// Move rasterized glyphs into the batch's atlas uploads (real frames only).
    pub fn finish(self) {
        let pending = with_cache(self.atlas, |c| std::mem::take(&mut c.pending));
        self.batch.patches.extend(pending);
        // Pack glyphs `layout` borrowed from the resource pack's font.
        self.batch.patches.extend(self.atlas.font.take_patches());
    }

    // ---- geometry, snapped to physical pixels ----
    fn px_x(&self, v: f32) -> f32 {
        (v * self.density).round()
    }
    fn px_y(&self, v: f32) -> f32 {
        (v * self.density).round()
    }
    fn raw_fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: u32) {
        if x1 > x0 && y1 > y0 {
            let s = self.scale;
            self.batch.fill(
                self.atlas,
                x0 / s,
                y0 / s,
                (x1 - x0) / s,
                (y1 - y0) / s,
                color,
            );
        }
    }
    fn corner_quad(&mut self, rect: Rect, x: f32, y: f32, r: f32, flip: (bool, bool), color: u32) {
        let (u0, u1) = if flip.0 {
            (rect.u1, rect.u0)
        } else {
            (rect.u0, rect.u1)
        };
        let (v0, v1) = if flip.1 {
            (rect.v1, rect.v0)
        } else {
            (rect.v0, rect.v1)
        };
        let s = self.scale;
        let (gx, gy, gr) = (x / s, y / s, r / s);
        self.batch.quad(
            [[gx, gy], [gx + gr, gy], [gx + gr, gy + gr], [gx, gy + gr]],
            [[u0, v0], [u1, v0], [u1, v1], [u0, v1]],
            color,
        );
    }
    fn corners(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, ring: bool, color: u32) {
        if r < 1.0 {
            return;
        }
        let atlas = self.atlas;
        if let Some(rect) = with_cache(atlas, |c| c.corner(atlas, r as u16, ring)) {
            self.corner_quad(rect, x0, y0, r, (false, false), color);
            self.corner_quad(rect, x1 - r, y0, r, (true, false), color);
            self.corner_quad(rect, x1 - r, y1 - r, r, (true, true), color);
            self.corner_quad(rect, x0, y1 - r, r, (false, true), color);
        }
    }
    /// A filled rectangle with rounded corners.
    pub(crate) fn rounded(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        if color >> 24 == 0 {
            return;
        }
        let (x0, y0, x1, y1) = (
            self.px_x(x),
            self.px_y(y),
            self.px_x(x + w),
            self.px_y(y + h),
        );
        let r = (radius * self.density)
            .round()
            .min(((x1 - x0) / 2.0).floor())
            .min(((y1 - y0) / 2.0).floor())
            .max(0.0);
        if r < 1.0 {
            self.raw_fill(x0, y0, x1, y1, color);
            return;
        }
        self.raw_fill(x0 + r, y0, x1 - r, y1, color);
        self.raw_fill(x0, y0 + r, x0 + r, y1 - r, color);
        self.raw_fill(x1 - r, y0 + r, x1, y1 - r, color);
        self.corners(x0, y0, x1, y1, r, false, color);
    }
    /// A 1px rounded border.
    pub(crate) fn border(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        if color >> 24 == 0 {
            return;
        }
        let (x0, y0, x1, y1) = (
            self.px_x(x),
            self.px_y(y),
            self.px_x(x + w),
            self.px_y(y + h),
        );
        let r = (radius * self.density)
            .round()
            .min(((x1 - x0) / 2.0).floor())
            .min(((y1 - y0) / 2.0).floor())
            .max(0.0);
        self.raw_fill(x0 + r, y0, x1 - r, y0 + 1.0, color);
        self.raw_fill(x0 + r, y1 - 1.0, x1 - r, y1, color);
        self.raw_fill(x0, y0 + r, x0 + 1.0, y1 - r, color);
        self.raw_fill(x1 - 1.0, y0 + r, x1, y1 - r, color);
        self.corners(x0, y0, x1, y1, r, true, color);
    }

    // ---- text ----
    /// `text` laid out at `px` pixels to the em: its advance in physical pixels.
    /// `§` codes are dropped (the design system keeps its own colours). A
    /// character Geist lacks, such as a pack's private-use icon, is the
    /// resource pack's default-font glyph: vanilla's 9px line scaled onto
    /// Geist's, or at GUI scale as the pack draws it when every character is
    /// such a glyph (a picture title).
    ///
    /// If `line` is provided, each quad's `(gx, gy, w, h, rect)` is emitted
    /// relative to `(x0, y0)` with baseline alignment in physical pixels,
    /// without heap allocation.
    fn layout(
        atlas: &HudAtlas,
        gui: f32,
        density: f32,
        line: Option<f32>,
        face: Face,
        px: f32,
        text: &str,
        mut emit: impl FnMut(f32, f32, f32, f32, Rect),
    ) -> f32 {
        with_cache(atlas, |c| {
            let (ascent, descent, scale, all_pack) = {
                let Some(fonts) = &c.fonts else {
                    return pack_layout(atlas, density, line, px, text, &mut emit);
                };
                let scale = fonts.scale(face, px);
                let f = fonts.face(face).as_scaled(scale);
                let (ascent, descent) = (f.ascent(), f.descent());
                let all_pack = unformatted(text).all(|ch| {
                    (!ch.is_whitespace() && fonts.face(face).glyph_id(ch).0 == 0)
                        .then(|| atlas.font.glyph(ch))
                        .filter(|g| g.rect.is_some() || g.right <= 0.0)
                        .is_some()
                });
                (ascent, descent, scale, all_pack)
            };
            let baseline =
                line.map(|l| ((l * density - (ascent - descent)) / 2.0 + ascent).round());
            let k = if all_pack {
                gui
            } else {
                (ascent - descent) / 9.0
            };
            let (mut pen, mut prev) = (0.0, None);
            for ch in unformatted(text) {
                let is_pack = !ch.is_whitespace()
                    && c.fonts
                        .as_ref()
                        .is_some_and(|f| f.face(face).glyph_id(ch).0 == 0);
                let pack = is_pack
                    .then(|| atlas.font.glyph(ch))
                    // The pack lacks it too (its missing glyph): Geist's box, like vanilla's.
                    .filter(|g| g.rect.is_some() || g.right <= 0.0);
                if let Some(g) = pack {
                    if let (Some(base), Some(rect)) = (baseline, g.rect) {
                        // Vanilla's baseline is 7 below the line's top.
                        let (x, y) = ((pen + g.left * k).round(), ((g.top - 7.0) * k).round());
                        emit(
                            x,
                            base + y,
                            (g.right - g.left) * k,
                            (g.bottom - g.top) * k,
                            rect,
                        );
                    }
                    pen += g.advance * k;
                    prev = None;
                    continue;
                }
                let (id, advance, kern) = {
                    let Some(fonts) = &c.fonts else {
                        break;
                    };
                    let font = fonts.face(face);
                    let id = font.glyph_id(ch);
                    let f = font.as_scaled(scale);
                    (id, f.h_advance(id), prev.map_or(0.0, |p| f.kern(p, id)))
                };
                pen += kern;
                if let Some(base) = baseline
                    && !ch.is_whitespace()
                {
                    let g = c.glyph(atlas, face, id, px);
                    if let Some(rect) = g.rect {
                        emit(
                            (pen + g.left).round(),
                            base + g.top,
                            rect.w as f32,
                            rect.h as f32,
                            rect,
                        );
                    }
                }
                pen += advance;
                prev = Some(id);
            }
            pen
        })
    }
    /// The largest size, up to `size`, at which `text` fits `room` dp: what a label wider than
    /// its box is drawn at. The design system's fonts shrink in proportion, measured again
    /// since a size is drawn at quarter pixels. The pack's font (no fonts given) draws at whole
    /// scales only, so a proportional shrink can round back to the same width: it takes the
    /// largest whole scale that fits, and never goes below the font's own pixels (text wider
    /// than `room` even then keeps that size).
    pub(crate) fn fit(&self, face: Face, size: f32, text: &str, room: f32) -> f32 {
        let wide = self.measure(face, size, text);
        if wide <= room || wide <= 0.0 {
            return size;
        }
        if with_cache(self.atlas, |c| c.fonts.is_none()) {
            let px = (size * self.density * 4.0).round() / 4.0;
            let scale = pack_scale(px);
            let fits = (room / (wide / scale)).floor().clamp(1.0, scale);
            return fits * PACK_LINE / PACK_LINE_PER_PX / self.density;
        }
        let quarter = 0.25 / self.density;
        let mut fit = size * room / wide;
        for _ in 0..FIT_STEPS {
            if self.measure(face, fit, text) <= room || fit <= quarter {
                break;
            }
            fit -= quarter;
        }
        fit
    }
    /// The advance of `text` in dp.
    pub(crate) fn measure(&self, face: Face, size: f32, text: &str) -> f32 {
        let px = (size * self.density * 4.0).round() / 4.0;
        Self::layout(
            self.atlas,
            self.scale,
            self.density,
            None,
            face,
            px,
            text,
            |_, _, _, _, _| {},
        ) / self.density
    }
    /// Draw a line of text in a `line`-tall box whose top is `y` (the
    /// launcher's line heights: about 1.45 × size for the interface);
    /// returns its width in dp.
    pub(crate) fn text_line(
        &mut self,
        face: Face,
        size: f32,
        line: f32,
        x: f32,
        y: f32,
        color: u32,
        text: &str,
    ) -> f32 {
        let px = (size * self.density * 4.0).round() / 4.0;
        let (x0, y0) = (self.px_x(x), self.px_y(y));
        let draw_line = if color >> 24 != 0 { Some(line) } else { None };
        let s = self.scale;
        let batch = &mut self.batch;
        let width = Self::layout(
            self.atlas,
            self.scale,
            self.density,
            draw_line,
            face,
            px,
            text,
            |gx, gy, w, h, rect| {
                batch.rect_uv((x0 + gx) / s, (y0 + gy) / s, w / s, h / s, rect, color);
            },
        );
        width / self.density
    }
    /// Text in a `1.45 × size` line box whose top is `y`.
    pub(crate) fn text(
        &mut self,
        face: Face,
        size: f32,
        x: f32,
        y: f32,
        color: u32,
        text: &str,
    ) -> f32 {
        self.text_line(face, size, (size * 1.45).round(), x, y, color, text)
    }
    pub(crate) fn text_centered(
        &mut self,
        face: Face,
        size: f32,
        cx: f32,
        y: f32,
        color: u32,
        text: &str,
    ) {
        let w = self.measure(face, size, text);
        self.text(face, size, cx - w / 2.0, y, color, text);
    }

    // ---- the launcher's components ----
}

// ---- the boot screen ----

/// The ice blue the boot wordmark's letters glow in while they decode, before
/// they cool to white over a grey tagline (`0x9BA1A6`).
const BOOT_GLOW: u32 = 0x5AB4FF;

/// When the first boot frame was drawn: the animation's clock.
static BOOT_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// The boot screen while the menu is not ready yet: on pure black, the
/// wordmark decodes from glowing blocks into its letters, left to right, then
/// cools to white with its tagline (1.5 seconds, then it holds).
/// Its sound, the player's own Minecraft beacon activation from the prepared resources at
/// `root`, starts with the first frame at `volume` (the master volume, 0..1) on the output
/// named `device` (the player's pick; empty for the system default).
pub fn draw_boot(atlas: &HudAtlas, batch: &mut HudBatch, volume: f32, root: &Path, device: &str) {
    let t = BOOT_START
        .get_or_init(|| {
            if volume > 0.0 {
                crate::audio::play_once(
                    root.to_owned(),
                    BOOT_SOUND,
                    volume,
                    3.0,
                    device.to_owned(),
                );
            }
            std::time::Instant::now()
        })
        .elapsed()
        .as_secs_f32();
    draw_boot_at(atlas, batch, t);
}

/// Draws the boot screen on the CPU, for the window while the renderer is still being built.
/// It shares [`draw_boot`]'s clock, so the renderer's frames carry the animation on.
pub struct BootPainter {
    atlas: HudAtlas,
    frame: Vec<u32>,
}

impl Default for BootPainter {
    fn default() -> Self {
        Self {
            atlas: HudAtlas::boot(),
            frame: Vec::new(),
        }
    }
}

impl BootPainter {
    /// The current frame at `size` physical pixels: `0x00RRGGBB`, top row first.
    /// The rest is as [`draw_boot`].
    pub fn frame(&mut self, size: [u32; 2], volume: f32, root: &Path, device: &str) -> &[u32] {
        self.frame_with_logs(size, volume, root, device, &[])
    }

    /// The same animation with the latest console lines layered below the wordmark.
    pub fn frame_with_logs(
        &mut self,
        size: [u32; 2],
        volume: f32,
        root: &Path,
        device: &str,
        logs: &[String],
    ) -> &[u32] {
        let mut batch = HudBatch::scratch(size);
        draw_boot(&self.atlas, &mut batch, volume, root, device);
        draw_boot_log(&self.atlas, &mut batch, logs);
        self.rasterize(size, &batch)
    }

    /// Blends `batch`'s quads over black, as the HUD pipeline does for the axis-aligned,
    /// pixel-snapped ones the boot screen is made of.
    fn rasterize(&mut self, size: [u32; 2], batch: &HudBatch) -> &[u32] {
        let [width, height] = size.map(|v| v as usize);
        let (aw, ah) = (self.atlas.width as usize, self.atlas.height as usize);
        for patch in &batch.patches {
            let row = patch.width as usize * 4;
            for (y, texels) in patch.rgba.chunks_exact(row.max(4)).enumerate() {
                let at = ((patch.y as usize + y) * aw + patch.x as usize) * 4;
                self.atlas.pixels[at..at + row].copy_from_slice(texels);
            }
        }
        self.frame.clear();
        self.frame.resize(width * height, 0);
        for quad in batch.vertices.as_chunks::<6>().0 {
            let color = quad[0].color;
            // The backdrop: the frame starts black.
            if color == 0xFF00_0000 {
                continue;
            }
            let corner = |pick: fn(f32, f32) -> f32, start: f32| {
                quad.iter().fold([start; 4], |c, v| {
                    [
                        pick(c[0], v.pos[0] * batch.scale),
                        pick(c[1], v.pos[1] * batch.scale),
                        pick(c[2], v.uv[0]),
                        pick(c[3], v.uv[1]),
                    ]
                })
            };
            let [x0, y0, u0, v0] = corner(f32::min, f32::MAX);
            let [x1, y1, u1, v1] = corner(f32::max, f32::MIN);
            let clip = |v: f32, max: usize| (v.round().max(0.0) as usize).min(max);
            for y in clip(y0, height)..clip(y1, height) {
                let v = v0 + (v1 - v0) * (y as f32 + 0.5 - y0) / (y1 - y0);
                let ty = ((v * ah as f32) as usize).min(ah - 1);
                for x in clip(x0, width)..clip(x1, width) {
                    let u = u0 + (u1 - u0) * (x as f32 + 0.5 - x0) / (x1 - x0);
                    let tx = ((u * aw as f32) as usize).min(aw - 1);
                    // Every texel here is white: only its coverage matters.
                    let coverage = u32::from(self.atlas.pixels[(ty * aw + tx) * 4 + 3]);
                    let a = coverage * (color >> 24) / 255;
                    let under = &mut self.frame[y * width + x];
                    let blend = |over: u32, shift: u32| {
                        (((over & 0xFF) * a + (*under >> shift & 0xFF) * (255 - a)) / 255) << shift
                    };
                    *under = blend(color, 16) | blend(color >> 8, 8) | blend(color >> 16, 0);
                }
            }
        }
        &self.frame
    }
}

/// How much faster than written below the boot animation plays: its last sparks fade at 2 s
/// there, so everything has settled within 1.5 s and a fast start cuts less of it off.
const BOOT_SPEED: f32 = 1.35;

/// The wordmark's letter size, tagline size and total height, shared by its animation
/// and the console layout so the log never covers it.
fn boot_wordmark_sizes(ui: &Ui<'_>) -> (f32, f32, f32) {
    let size = (ui.w / 16.0).clamp(display(), 96.0);
    let small = (size * 0.25).clamp(micro(), 18.0);
    let block = size * 1.45 + small * 0.6 + small * 1.5;
    (size, small, block)
}

/// The boot screen `t` seconds into its animation.
fn draw_boot_at(atlas: &HudAtlas, batch: &mut HudBatch, t: f32) {
    let t = t * BOOT_SPEED;
    // Pure black under everything: the frame's panorama (the title artwork
    // once the bundle is in) must not leak through.
    batch.fill(
        atlas,
        0.0,
        0.0,
        batch.width,
        batch.height,
        color::hex(0x000000, 255),
    );
    let mut ui = Ui::new(atlas, batch, (0.0, 0.0));
    let (size, small, block) = boot_wordmark_sizes(&ui);
    let top = (ui.h - block) / 2.0;
    let word = "Horizon";
    let left = (ui.w - ui.measure(Face::SemiBold, size, word)) / 2.0;
    let d = ui.density;
    let fill = |ui: &mut Ui, x: f32, y: f32, w: f32, h: f32, c: u32| {
        ui.raw_fill(x * d, y * d, (x + w) * d, (y + h) * d, c)
    };
    // Sparks drifting up around the wordmark while it decodes.
    let sparks = 1.0 - smooth(1.2, 2.0, t);
    if sparks > 0.0 {
        for k in 0..18u32 {
            let x = ui.w / 2.0 + (noise(k, 1) - 0.5) * size * 5.0;
            let y = top + size * 0.7 + (noise(k, 2) - 0.5) * size * 1.6 - t * size * 0.25;
            let twinkle = 0.5 + 0.5 * (t * 9.0 + noise(k, 3) * 6.3).sin();
            let a = sparks * smooth(0.1, 0.4, t) * twinkle;
            let s = size * 0.035 * (1.0 + noise(k, 4));
            fill(&mut ui, x, y, s, s, alpha(BOOT_GLOW, a * 0.9));
        }
    }
    for (i, ch) in word.char_indices() {
        let x = left + ui.measure(Face::SemiBold, size, &word[..i]);
        let w = ui.measure(Face::SemiBold, size, &word[i..i + ch.len_utf8()]);
        let n = i as u32;
        let shows = 0.08 * n as f32;
        let locks = 0.55 + 0.11 * n as f32;
        if t < shows {
            continue;
        }
        if t < locks {
            // Scrambling: a few glowing blocks inside the letter's cell,
            // reshuffled every 70 ms.
            let step = (t / 0.07) as u32;
            let (cy, ch_h) = (top + size * 0.38, size * 0.74);
            for b in 0..3u32 {
                let seed = n * 97 + step * 13 + b;
                let bw = w * (0.3 + 0.5 * noise(seed, 5));
                let bh = ch_h * (0.25 + 0.45 * noise(seed, 6));
                let bx = x + (w - bw) * noise(seed, 7);
                let by = cy + (ch_h - bh) * noise(seed, 8);
                fill(
                    &mut ui,
                    bx - 1.5,
                    by - 1.5,
                    bw + 3.0,
                    bh + 3.0,
                    alpha(BOOT_GLOW, 0.25),
                );
                fill(
                    &mut ui,
                    bx,
                    by,
                    bw,
                    bh,
                    alpha(mix(BOOT_GLOW, 0xFFFFFF, 0.3), 0.95),
                );
            }
            continue;
        }
        // Locked: the letter glows blue, then cools to white.
        let cool = smooth(locks, locks + 0.7, t);
        let glow = 1.0 - cool;
        if glow > 0.0 {
            for (dx, dy) in [(-2.0, 0.0), (2.0, 0.0), (0.0, -2.0), (0.0, 2.0)] {
                let c = alpha(BOOT_GLOW, 0.35 * glow);
                ui.text(
                    Face::SemiBold,
                    size,
                    x + dx,
                    top + dy,
                    c,
                    &word[i..i + ch.len_utf8()],
                );
            }
        }
        let c = color::hex(mix(BOOT_GLOW, 0xFFFFFF, 0.35 + 0.65 * cool), 255);
        ui.text(Face::SemiBold, size, x, top, c, &word[i..i + ch.len_utf8()]);
    }
    let tag = smooth(1.3, 1.9, t);
    if tag > 0.0 {
        ui.text_centered(
            Face::Mono,
            small,
            ui.w / 2.0,
            top + size * 1.45 + small * 0.6,
            alpha(mix(BOOT_GLOW, 0x9BA1A6, tag), tag),
            "Rust based minecraft client",
        );
    }
    ui.finish();
}

/// The console's newest lines at the bottom left, wrapping within half the screen.
/// Grow upwards only into the space below the animation, not over its letters or tagline.
pub fn draw_boot_log(atlas: &HudAtlas, batch: &mut HudBatch, logs: &[String]) {
    if logs.is_empty() {
        return;
    }
    let mut ui = Ui::new(atlas, batch, (0.0, 0.0));
    let (size, line, pad) = (micro(), micro() * 1.5, 16.0);
    let (_, _, block) = boot_wordmark_sizes(&ui);
    let top = (ui.h + block) / 2.0 + pad;
    let max_w = ui.w / 2.0 - pad * 2.0;
    let max_rows = (((ui.h - pad - top) / line) as usize).min(24);
    if max_rows == 0 || max_w < size * 2.0 {
        return;
    }
    let mut y = ui.h - pad - line;
    let mut drawn = 0;
    'lines: for text in logs.iter().rev() {
        // The logger already keeps a bounded recent tail. A single unusual message shouldn't
        // make each boot frame lay out unlimited text; keep a UTF-8 prefix and mark the cut.
        let end = text.floor_char_boundary(1024);
        let text = if end < text.len() {
            std::borrow::Cow::Owned(format!("{}…", &text[..end]))
        } else {
            std::borrow::Cow::Borrowed(text.as_str())
        };
        let chunks = wrapping_lines(&ui, Face::Mono, size, &text, max_w);
        for chunk in chunks.iter().rev() {
            if drawn == max_rows {
                break 'lines;
            }
            ui.text(Face::Mono, size, pad, y, color::hex(0x9BA1A6, 255), chunk);
            y -= line;
            drawn += 1;
        }
    }
    ui.finish();
}

/// Wrap at words or, for a long token such as a file path, at character boundaries.
fn wrapping_lines(ui: &Ui, face: Face, size: f32, text: &str, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if ui.measure(face, size, &candidate) <= max_w {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            if ui.measure(face, size, word) <= max_w {
                line = word.to_owned();
                continue;
            }
        }
        // For a token whose width grows monotonically, stop measuring at each next row boundary
        // rather than laying out its entire remaining suffix again. Pack fallback can change scale
        // with the surrounding text, so preserve the full-width check for it and formatted text.
        let bounded_prefixes = with_cache(ui.atlas, |cache| {
            let Some(fonts) = &cache.fonts else {
                return false;
            };
            let px = (size * ui.density * 4.0).round() / 4.0;
            let font = fonts.face(face);
            let scaled = font.as_scaled(fonts.scale(face, px));
            let mut prev = None;
            word.chars().all(|ch| {
                let id = font.glyph_id(ch);
                if ch == '§' || id.0 == 0 {
                    return false;
                }
                let advance = scaled.h_advance(id);
                let step = advance + prev.map_or(0.0, |p| scaled.kern(p, id));
                prev = Some(id);
                advance >= 0.0 && step >= 0.0
            })
        });
        let mut word = word;
        loop {
            if !bounded_prefixes && ui.measure(face, size, word) <= max_w {
                line = word.to_owned();
                break;
            }
            let mut end = 0;
            for (i, ch) in word.char_indices() {
                let next = i + ch.len_utf8();
                if i > 0 && ui.measure(face, size, &word[..next]) > max_w {
                    break;
                }
                end = next;
            }
            if end == word.len() && ui.measure(face, size, word) <= max_w {
                // The final partial row can still take the next word.
                line = word.to_owned();
                break;
            }
            lines.push(word[..end].to_owned());
            word = &word[end..];
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The vanilla sound under the boot animation: the beacon powering up.
const BOOT_SOUND: &str = "assets/minecraft/sounds/block/beacon/activate.ogg";

/// 0 before `a`, 1 after `b`, eased in between.
fn smooth(a: f32, b: f32, t: f32) -> f32 {
    let x = ((t - a) / (b - a)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A repeatable pseudo-random value in `0..1` for `seed` and `salt`.
fn noise(seed: u32, salt: u32) -> f32 {
    let mut h = seed.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h & 0xFF_FFFF) as f32 / 16_777_216.0
}

/// `a` blended toward `b` by `k` (RGB).
fn mix(a: u32, b: u32, k: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((x + (y - x) * k).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// `rgb` at opacity `a` (0..1).
fn alpha(rgb: u32, a: f32) -> u32 {
    color::hex(rgb & 0xFF_FFFF, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn setting_a_preference_keeps_the_previous_file_readable() {
        let dir = std::env::temp_dir().join(format!("horizon-ui-pref-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("horizon.txt");
        std::fs::write(&path, "other:true\nchoice:old\n").unwrap();
        let mut open = std::fs::File::open(&path).unwrap();
        set_preference(&dir, "choice", Some("new"));
        let mut old = String::new();
        std::io::Read::read_to_string(&mut open, &mut old).unwrap();
        assert_eq!(old, "other:true\nchoice:old\n");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "other:true\nchoice:new\n"
        );
        std::fs::write(&path, b"other:\xff").unwrap();
        set_preference(&dir, "choice", Some("next"));
        assert_eq!(std::fs::read(&path).unwrap(), b"other:\xff");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atlas_reload_regenerates_text_and_corners_at_the_same_address() {
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            (Path::new("/nonexistent/horizon-test-assets")).to_owned(),
        ))
        .unwrap();
        reset_atlas();
        let draw = |cache: &mut Cache| {
            let glyph = cache
                .fonts
                .as_ref()
                .unwrap()
                .face(Face::Regular)
                .glyph_id('A');
            assert!(
                cache
                    .glyph(&atlas, Face::Regular, glyph, 16.0)
                    .rect
                    .is_some()
            );
            assert!(cache.corner(&atlas, 8, false).is_some());
            std::mem::take(&mut cache.pending)
        };
        let before = with_cache(&atlas, draw);
        assert_eq!(before.len(), 2);
        assert!(with_cache(&atlas, draw).is_empty());
        reset_atlas();
        let after = with_cache(&atlas, draw);
        assert_eq!(after.len(), 2);
        for (a, b) in before.iter().zip(&after) {
            assert_eq!((a.x, a.y, a.width, a.height), (b.x, b.y, b.width, b.height));
            assert_eq!(a.rgba, b.rgba);
        }
        reset_atlas();
    }

    #[test]
    fn the_boot_atlas_holds_the_run_time_glyph_region_without_a_pack() {
        let atlas = HudAtlas::boot();
        assert_eq!((atlas.width, atlas.height), (1024, 1024));
        assert_eq!(
            atlas.sprites["horizon/ui-text"].texels((atlas.width, atlas.height)),
            (1024, 512)
        );
        assert_eq!(
            atlas.sprites["horizon/white"].texels((atlas.width, atlas.height)),
            (4, 4)
        );
    }

    #[test]
    fn the_boot_wordmark_decodes_in_blue_then_settles_white_and_centred() {
        reset_atlas();
        let atlas = HudAtlas::boot();
        let blue = |batch: &HudBatch| {
            batch
                .vertices
                .iter()
                .any(|v| v.color >> 24 != 0 && (v.color >> 16) & 0xFF > (v.color & 0xFF) + 0x20)
        };

        let mut batch = HudBatch::scratch([1280, 720]);
        draw_boot_at(&atlas, &mut batch, 0.4);
        // The first quad is the pure black backdrop over the frame's panorama.
        let (w, h) = (batch.width, batch.height);
        let bg = &batch.vertices[..6];
        assert!(bg.iter().all(|v| v.color == 0xFF00_0000));
        assert!(bg.iter().all(|v| v.pos[0] == 0.0 || v.pos[0] == w));
        assert!(bg.iter().all(|v| v.pos[1] == 0.0 || v.pos[1] == h));
        assert!(blue(&batch), "mid-decode, the letters glow blue");

        let mut batch = HudBatch::scratch([1280, 720]);
        // Every letter, the glow and the tagline have settled by 1.5 s.
        draw_boot_at(&atlas, &mut batch, 1.5);
        assert!(!blue(&batch), "once settled, only white and grey are left");
        assert!(
            !batch.patches.is_empty(),
            "the glyphs are queued for the atlas"
        );
        let (min, max) = batch.vertices[6..]
            .iter()
            .map(|v| v.pos[0])
            .fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
        assert!(
            ((min + max) / 2.0 - w / 2.0).abs() < 1.0,
            "the wordmark is centred"
        );
        reset_atlas();
    }

    #[test]
    fn the_boot_screen_shows_before_the_renderer_exists() {
        reset_atlas();
        let mut painter = BootPainter::default();
        let size = [1280, 720];
        let mut frame = |t: f32| {
            let mut batch = HudBatch::scratch(size);
            draw_boot_at(&painter.atlas, &mut batch, t);
            painter.rasterize(size, &batch).to_vec()
        };
        let rgb = |p: u32| [p >> 16 & 0xFF, p >> 8 & 0xFF, p & 0xFF];
        let decoding = frame(0.4);
        assert!(
            decoding
                .iter()
                .map(|&p| rgb(p))
                .any(|[r, _, b]| b > r + 0x40),
            "the letters decode in blue"
        );
        let settled = frame(1.5);
        assert_eq!(settled[0], 0, "on pure black");
        // The wordmark is centred above the middle row's neighbourhood, in full white.
        let lit: Vec<usize> = (0..settled.len())
            .filter(|&i| settled[i] == 0x00FF_FFFF)
            .map(|i| i % 1280)
            .collect();
        let (left, right) = (lit.iter().min().unwrap(), lit.iter().max().unwrap());
        assert!(right - left > 200, "the whole word, {left}..{right}");
        assert!(
            (left + right).abs_diff(1280) < 16,
            "centred, {left}..{right}"
        );
        assert!(
            settled
                .iter()
                .map(|&p| rgb(p))
                .all(|[r, _, b]| b <= r + 0x20)
        );
        reset_atlas();
    }

    #[test]
    fn boot_console_shows_newest_lines_without_covering_the_animation() {
        reset_atlas();
        let mut painter = BootPainter::default();
        let size = [1280, 720];
        let mut frame = |logs: &[String]| {
            let mut batch = HudBatch::scratch(size);
            draw_boot_at(&painter.atlas, &mut batch, 1.5);
            draw_boot_log(&painter.atlas, &mut batch, logs);
            painter.rasterize(size, &batch).to_vec()
        };
        let blank = frame(&[]);
        let width = size[0] as usize;
        let bottom = blank.iter().rposition(|&pixel| pixel != 0).unwrap() / width;
        let newest = "ready: resources loaded".to_owned();
        let one = frame(std::slice::from_ref(&newest));
        assert_ne!(blank, one, "the latest line is visible");
        let long = format!("earlier: {}", "long-unbroken-path/".repeat(20));
        let mut logs = vec![long; 50];
        logs.push(newest);
        let many = frame(&logs);
        let changed: Vec<_> = blank
            .iter()
            .zip(&many)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        assert!(!changed.is_empty(), "the log adds visible pixels");
        assert!(
            changed
                .iter()
                .all(|&i| i / width > bottom && i % width < width / 2),
            "the log stays below the wordmark and in the left half"
        );
        assert!(
            blank
                .iter()
                .zip(&one)
                .zip(&many)
                .all(|((old, new), all)| old == new || new == all),
            "the newest line remains at the bottom even after a full console tail"
        );
        assert_ne!(
            one,
            frame(&["ready: device created".to_owned()]),
            "the rendered console changes with the live line"
        );
        reset_atlas();
    }

    #[test]
    fn boot_console_wraps_long_utf8_tokens_and_keeps_the_final_partial_row() {
        reset_atlas();
        let atlas = HudAtlas::boot();
        let mut batch = HudBatch::scratch([1280, 720]);
        let ui = Ui::new(&atlas, &mut batch, (0.0, 0.0));
        let size = micro();
        let room = ui.measure(Face::Mono, size, "abcd") + 0.25;
        assert_eq!(
            wrapping_lines(&ui, Face::Mono, size, "abcdefghij z", room),
            ["abcd", "efgh", "ij z"]
        );
        let room = ui.measure(Face::Mono, size, "éééé") + 0.25;
        assert_eq!(
            wrapping_lines(&ui, Face::Mono, size, "éééééééééé z", room),
            ["éééé", "éééé", "éé z"]
        );
        assert_eq!(
            wrapping_lines(&ui, Face::Mono, size, "éé z", 0.1),
            ["é", "é", "z"],
            "even a glyph wider than the row is emitted and makes progress"
        );
        reset_atlas();
    }

    /// The quads' top-left corners and UVs `text_line` draws for `text`.
    fn drawn(atlas: &HudAtlas, text: &str) -> (f32, Vec<([f32; 2], [f32; 2])>) {
        let mut batch = HudBatch::new(
            [1280, 720],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        );
        let mut ui = Ui::new(atlas, &mut batch, (0.0, 0.0));
        let w = ui.text_line(Face::Medium, body(), 20.0, 10.0, 10.0, color::text(), text);
        let quads = batch
            .vertices
            .iter()
            .step_by(6)
            .map(|v| (v.pos, v.uv))
            .collect();
        (w, quads)
    }

    #[test]
    fn section_sign_codes_are_formatting_not_text() {
        reset_atlas();
        let atlas = HudAtlas::boot();
        // A pack's lang gives `menu.options` as "§6Options..." (vanilla draws it gold).
        assert_eq!(drawn(&atlas, "§6Options..."), drawn(&atlas, "Options..."));
        assert_eq!(drawn(&atlas, "§lA§r§"), drawn(&atlas, "A"));
        reset_atlas();
    }

    #[test]
    fn with_no_fonts_given_text_is_the_packs_font_at_the_asked_size() {
        let root = std::env::temp_dir().join(format!("hz-ui-nofonts-{}", std::process::id()));
        let font = root.join("assets/minecraft/font");
        let tex = root.join("assets/minecraft/textures/font");
        std::fs::create_dir_all(&font).unwrap();
        std::fs::create_dir_all(&tex).unwrap();
        std::fs::write(
            font.join("default.json"),
            r#"{"providers":[{"type":"bitmap","file":"minecraft:font/a.png","ascent":7,"chars":["a"]}]}"#,
        )
        .unwrap();
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 8, 8);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[255; 256])
            .unwrap();
        std::fs::write(tex.join("a.png"), png).unwrap();
        reset_atlas();
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        ))
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let a = atlas.font.glyph('a');
        let uv = a.rect.map(|r| [r.u0, r.v0]).expect("the pack draws a");
        // A key's label: every letter is drawn, the pack's bitmap, as wide as the pack says, at
        // the whole-pixel scale nearest the asked size (23 px: a 27.6 px line, 3 font pixels).
        assert_eq!(pack_scale(23.0), 3.0);
        assert_eq!(
            pack_scale(19.0),
            3.0,
            "a 22.8 px line is nearer three than two"
        );
        assert_eq!(pack_scale(2.0), 1.0, "never below the font's own pixels");
        // A 27 px line holds the pack's 9-pixel line at scale 3 exactly: the baseline, 7 down,
        // is 21 px, so a glyph whose top is the font's ascent starts at the line's top.
        let mut quads = Vec::new();
        let w = pack_layout(&atlas, 1.0, Some(27.0), 23.0, "aa", |x, y, w, h, r| {
            quads.push((x, y, w, h, r))
        });
        assert_eq!(quads.len(), 2);
        assert!(quads.iter().all(|q| [q.4.u0, q.4.v0] == uv));
        assert!(
            quads
                .iter()
                .all(|q| q.1 == 21.0 + ((a.top - 7.0) * 3.0).round()),
            "{quads:?}"
        );
        assert!((w - 2.0 * a.advance * 3.0).abs() < 0.01, "{w}");
        // Measuring draws nothing but keeps the width.
        let mut drawn = 0;
        let mw = pack_layout(&atlas, 1.0, None, 23.0, "aa", |_, _, _, _, _| drawn += 1);
        assert!(drawn == 0 && mw == w);
        reset_atlas();
    }

    /// A pack font of one 8x8 glyph, `a`, in a scratch folder named after `tag`.
    fn one_glyph_pack(tag: &str) -> HudAtlas {
        let root = std::env::temp_dir().join(format!("hz-ui-{tag}-{}", std::process::id()));
        let font = root.join("assets/minecraft/font");
        let tex = root.join("assets/minecraft/textures/font");
        std::fs::create_dir_all(&font).unwrap();
        std::fs::create_dir_all(&tex).unwrap();
        std::fs::write(
            font.join("default.json"),
            r#"{"providers":[{"type":"bitmap","file":"minecraft:font/a.png","ascent":7,"chars":["a"]}]}"#,
        )
        .unwrap();
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 8, 8);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[255; 256])
            .unwrap();
        std::fs::write(tex.join("a.png"), png).unwrap();
        reset_atlas();
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        ))
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        atlas
    }

    /// Start this thread's text cache for `atlas` with no fonts given, as vanilla's look runs
    /// (unit tests otherwise take the design system's).
    fn without_fonts(atlas: &HudAtlas) {
        CACHE.with(|c| {
            *c.borrow_mut() = Some(Cache {
                fonts: None,
                entries: HashMap::new(),
                shelf: (0, 0, 0),
                pending: Vec::new(),
                atlas: atlas as *const HudAtlas as usize,
            })
        });
    }

    /// With the pack's font, a label wider than its key is drawn at the largest whole scale that
    /// fits, and its glyphs stay inside the room: a proportional shrink alone rounds back to the
    /// same scale (13 dp at scale 2, asked 70/80 of it: 11.375 dp, still scale 2).
    #[test]
    fn text_fitted_in_the_packs_font_stays_inside_its_room() {
        let atlas = one_glyph_pack("fit");
        without_fonts(&atlas);
        let mut batch = HudBatch::new(
            [1040, 700],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        let ui = Ui::new(&atlas, &mut batch, (0.0, 0.0));
        assert_eq!(ui.density, 1.0);
        let (face, size, label) = (Face::Medium, 13.0, "aaaa");
        let wide = ui.measure(face, size, label);
        let room = wide * 70.0 / 80.0;
        let once = size * room / wide;
        assert_eq!(
            ui.measure(face, once, label),
            wide,
            "one proportional shrink keeps scale 2"
        );
        let fit = ui.fit(face, size, label, room);
        assert!(ui.measure(face, fit, label) <= room);
        assert_eq!(
            ui.measure(face, fit, label),
            wide / 2.0,
            "the next whole scale down: 1"
        );
        // Drawn there, every glyph lies between the room's edges.
        let mut batch = HudBatch::new(
            [1040, 700],
            crate::hud::GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        let mut ui = Ui::new(&atlas, &mut batch, (0.0, 0.0));
        let (x, density) = (10.0, ui.density);
        ui.text_line(face, fit, 20.0, x, 10.0, u32::MAX, label);
        assert!(!batch.vertices.is_empty());
        // The batch is in GUI pixels: physical pixels over its scale.
        for v in &batch.vertices {
            let dp = v.pos[0] * batch.scale / density;
            assert!(
                (x..=x + room).contains(&dp),
                "{dp} dp outside {x}..{}",
                x + room
            );
        }
        // Text that fits keeps its size; a word too wide even at the font's own pixels (a hint
        // wider than its panel) stays at scale 1 rather than vanishing.
        let ui = Ui::new(&atlas, &mut batch, (0.0, 0.0));
        assert_eq!(ui.fit(face, size, label, wide), size);
        let one = ui.measure(face, ui.fit(face, size, label, 1.0), label);
        assert_eq!(one, wide / 2.0);
        reset_atlas();
    }

    #[test]
    fn a_private_use_glyph_geist_lacks_is_the_packs_bitmap() {
        let root = std::env::temp_dir().join(format!("hz-ui-pua-{}", std::process::id()));
        let font = root.join("assets/minecraft/font");
        let tex = root.join("assets/minecraft/textures/font");
        std::fs::create_dir_all(&font).unwrap();
        std::fs::create_dir_all(&tex).unwrap();
        std::fs::write(
            font.join("default.json"),
            r#"{"providers":[{"type":"bitmap","file":"minecraft:font/icon.png","ascent":7,"chars":[""]}]}"#,
        )
        .unwrap();
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 8, 8);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[255; 256])
            .unwrap();
        std::fs::write(tex.join("icon.png"), png).unwrap();
        reset_atlas();
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        ))
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let icon = atlas.font.glyph('\u{e238}');
        let uv = icon
            .rect
            .map(|r| [r.u0, r.v0])
            .expect("the pack draws U+E238");
        // Alone (a picture label) and inside a Geist line, the quad is the pack's bitmap.
        for text in ["\u{e238}", "Quit \u{e238}"] {
            let (w, quads) = drawn(&atlas, text);
            assert_eq!(quads.last().unwrap().1, uv, "{text:?}");
            assert!(w > 0.0);
        }
        // Alone it is drawn as the pack draws it: 8 GUI pixels wide, advance 9.
        let (w, quads) = drawn(&atlas, "\u{e238}");
        assert_eq!(quads.len(), 1);
        let mut batch = HudBatch::new(
            [1280, 720],
            crate::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        );
        let ui = Ui::new(&atlas, &mut batch, (0.0, 0.0));
        assert!(
            (w * ui.density / ui.scale - icon.advance).abs() < 0.01,
            "{w}"
        );
        reset_atlas();
    }
}
