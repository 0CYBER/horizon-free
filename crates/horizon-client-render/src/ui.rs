//! Shared GUI widgets drawn as HUD quads: nine-slice sprites (gui.scaling
//! metadata), buttons, sliders, tiled menu backgrounds, separators and the
//! EditBox text field with vanilla cursor, selection and scrolling.
pub mod frame_button;

use crate::{
    hud::{GuiQuad, HudAtlas, HudBatch, Rect, rgba},
    text::Text,
};
use horizon_assets::resource_source::ResourceSource;
use std::{collections::HashMap, sync::RwLock, time::Instant};

/// `GuiSpriteScaling.NineSlice`: the sprite's size in GUI pixels, whatever
/// its texture's resolution, its borders (left, top, right, bottom) in the
/// same units, and whether the edges and centre stretch rather than tile.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NineSlice {
    width: u32,
    height: u32,
    border: [u32; 4],
    stretch_inner: bool,
}
/// A GUI sprite's `gui.scaling` metadata.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scaling {
    Stretch,
    NineSlice(NineSlice),
    Tile { width: u32, height: u32 },
}

/// GUI sprite scaling from `.png.mcmeta` files.
static SCALING: RwLock<Option<HashMap<String, Scaling>>> = RwLock::new(None);

/// A `gui.scaling` section of type `nine_slice`.
fn parse_nine_slice(v: &serde_json::Value) -> Option<NineSlice> {
    let s = &v["gui"]["scaling"];
    if s["type"] != "nine_slice" {
        return None;
    }
    let size = |k: &str| s[k].as_u64().map(|n| n as u32);
    let border = &s["border"];
    let border = if let Some(n) = border.as_u64() {
        [n as u32; 4]
    } else {
        let g = |k: &str| border[k].as_u64().unwrap_or(0) as u32;
        [g("left"), g("top"), g("right"), g("bottom")]
    };
    let (width, height) = (size("width")?, size("height")?);
    // `NineSlice.validate`: borders that meet leave no centre slice, so the
    // sprite has no nine-slice metadata (vanilla draws it as a stretch).
    let [l, t, r, b] = border;
    if l.saturating_add(r) >= width || t.saturating_add(b) >= height {
        return None;
    }
    Some(NineSlice {
        width,
        height,
        border,
        stretch_inner: s["stretch_inner"].as_bool().unwrap_or(false),
    })
}
/// A `gui.scaling` section of type `tile`.
fn parse_tile(v: &serde_json::Value) -> Option<Scaling> {
    let s = &v["gui"]["scaling"];
    if s["type"] != "tile" {
        return None;
    }
    // `GuiSpriteScaling.Tile` reads both through `ExtraCodecs.POSITIVE_INT`
    // (1..=i32::MAX): zero or an out-of-range size leaves the sprite without
    // scaling, so it falls back to a stretch.
    let dimension = |k: &str| {
        i32::try_from(s[k].as_i64()?)
            .ok()
            .filter(|n| *n > 0)
            .map(|n| n as u32)
    };
    Some(Scaling::Tile {
        width: dimension("width")?,
        height: dimension("height")?,
    })
}
/// Parse a `gui.scaling` section, including the explicit stretch form.
fn parse_scaling(v: &serde_json::Value) -> Option<Scaling> {
    let s = &v["gui"]["scaling"];
    match s["type"].as_str()? {
        "stretch" => Some(Scaling::Stretch),
        "nine_slice" => parse_nine_slice(v).map(Scaling::NineSlice),
        "tile" => parse_tile(v),
        _ => None,
    }
}
/// Read `gui.scaling` metadata for every GUI sprite under `root`.
pub fn load_metadata(root: &ResourceSource) {
    set_metadata(read_metadata(root));
}
/// The GUI sprites' `gui.scaling` metadata of a resource root, read off the
/// render thread by a pack reload ([`read_metadata`]) and put in use with
/// [`set_metadata`].
pub struct UiMetadata(HashMap<String, Scaling>);
/// Puts read metadata in use ([`load_metadata`] in two halves).
pub fn set_metadata(metadata: UiMetadata) {
    *SCALING.write().unwrap_or_else(|e| e.into_inner()) = Some(metadata.0);
}
/// Reads the metadata [`load_metadata`] puts in use, without putting it in use. Another
/// namespace's sprites are named with it (`lobby:gui/sprites/...`), as the GUI atlas packs them.
pub fn read_metadata(root: &ResourceSource) -> UiMetadata {
    let mut map = HashMap::new();
    for namespace in root.namespaces("assets") {
        let base = format!("assets/{namespace}/textures/");
        let prefix = match namespace.as_str() {
            "minecraft" => String::new(),
            namespace => format!("{namespace}:"),
        };
        for name in root.list(&format!("{base}gui/sprites/")) {
            let Some(stripped) = name.strip_suffix(".png.mcmeta") else {
                continue;
            };
            let Ok(text) = root.read_to_string(&name) else {
                continue;
            };
            let Some(scaling) = crate::packs::first_json::<serde_json::Value>(text.as_bytes())
                .ok()
                .as_ref()
                .and_then(parse_scaling)
            else {
                continue;
            };
            let key = stripped.strip_prefix(base.as_str()).unwrap_or_default();
            map.insert(format!("{prefix}{key}"), scaling);
        }
    }
    UiMetadata(map)
}
/// The installed nine-slice metadata for `sprite` (width, height, border,
/// stretch_inner), when its `.png.mcmeta` declares one.
pub fn installed_nine_slice(sprite: &str) -> Option<(u32, u32, [u32; 4], bool)> {
    match scaling_metadata(sprite) {
        Some(Scaling::NineSlice(n)) => Some((n.width, n.height, n.border, n.stretch_inner)),
        _ => None,
    }
}
/// The sprite's scaling metadata, when its `.png.mcmeta` has any.
fn scaling_metadata(sprite: &str) -> Option<Scaling> {
    SCALING
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(sprite).copied())
}
/// The sprite's scaling. A `nine_slice` caller keeps the existing widget
/// border fallbacks when metadata is absent; `blit_sprite` passes `false` so
/// an unannotated sprite stretches as vanilla does.
fn scaling(sprite: &str, r: &Rect, widget_fallback: bool) -> Scaling {
    if let Some(metadata) = scaling_metadata(sprite) {
        return metadata;
    }
    if !widget_fallback {
        return Scaling::Stretch;
    }
    let border = match sprite {
        "horizon/jei/button_enabled_v2"
        | "horizon/jei/button_disabled_v2"
        | "horizon/jei/button_highlight_v2" => [6; 4],
        "horizon/jei/search_background_v2" => [6; 4],
        "horizon/jei/interactive_ingredient_tooltip_background" => [16; 4],
        "horizon/jei/recipe_preview_background_v2" => [16; 4],
        "horizon/jei/scrollbar_background_v2" => [6; 4],
        "horizon/jei/scrollbar_marker_v2" => [2, 2, 2, 1],
        "gui/sprites/widget/button"
        | "gui/sprites/widget/button_highlighted"
        | "gui/sprites/widget/button_disabled" => [3; 4],
        "gui/sprites/widget/slider_handle" | "gui/sprites/widget/slider_handle_highlighted" => {
            [2, 2, 2, 3]
        }
        _ => [1; 4],
    };
    Scaling::NineSlice(NineSlice {
        width: r.w,
        height: r.h,
        border,
        stretch_inner: false,
    })
}
/// The region `[x, y, w, h]` of a sprite `size` GUI pixels large, in its
/// own units (`TextureAtlasSprite.getU(x / width)`).
pub(crate) fn sub(r: Rect, size: [f32; 2], [x, y, w, h]: [f32; 4]) -> Rect {
    let (du, dv) = ((r.u1 - r.u0) / size[0], (r.v1 - r.v0) / size[1]);
    Rect {
        u0: r.u0 + x * du,
        v0: r.v0 + y * dv,
        u1: r.u0 + (x + w) * du,
        v1: r.v0 + (y + h) * dv,
        w: w as u32,
        h: h as u32,
    }
}
/// `blitTiledSprite`: `src` (a region of a sprite `size` large, in its
/// units) repeated over `dst` from its top left, the last row and column cut.
fn tile(
    batch: &mut HudBatch,
    quad: GuiQuad<'_>,
    size: [f32; 2],
    src: [f32; 4],
    dst: [f32; 4],
    color: u32,
) {
    let [sx, sy, sw, sh] = src;
    let [dx, dy, dw, dh] = dst;
    if sw <= 0.0 || sh <= 0.0 || dw <= 0.0 || dh <= 0.0 {
        return;
    }
    let mut y = 0.0;
    while y < dh {
        let h = sh.min(dh - y);
        let mut x = 0.0;
        while x < dw {
            let w = sw.min(dw - x);
            quad.crop(size, [sx, sy, w, h])
                .draw(batch, [dx + x, dy + y, w, h], color);
            x += sw;
        }
        y += sh;
    }
}
/// `GuiGraphicsExtractor.blitNineSlicedSprite`: the corners at their size,
/// the edges and centre tiled (or stretched with `stretch_inner`), all in
/// the sprite's `gui.scaling` units, so a high-resolution pack's sprite draws
/// as the default one does.
pub fn nine_slice(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
) {
    blit_scaled_sprite(batch, atlas, sprite, [x, y, w, h], color, true);
}
/// `GuiGraphicsExtractor.blitSprite`: a sprite over `w` × `h` as its
/// `gui.scaling` says: tiled, nine-sliced, or stretched when it has no
/// metadata.
pub fn blit_sprite(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
) {
    blit_scaled_sprite(batch, atlas, sprite, [x, y, w, h], color, false);
}
fn blit_scaled_sprite(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    at: [f32; 4],
    color: u32,
    widget_fallback: bool,
) {
    if let Some(quad) = GuiQuad::packed(atlas, sprite) {
        match crate::hud::sprite_modifiers::draws(atlas, sprite, quad.native, at, color) {
            Some(draws) => {
                for d in draws {
                    draw_scaling(
                        batch,
                        GuiQuad::native(d.rect),
                        scaling(&d.key, &d.rect, widget_fallback),
                        d.at,
                        d.color,
                    );
                }
            }
            None => draw_scaling(
                batch,
                quad,
                scaling(sprite, &quad.native, widget_fallback),
                at,
                color,
            ),
        }
    }
}
/// `GuiGraphicsExtractor.blit(location, x, y, u, v, width, height, textureWidth,
/// textureHeight)`: a `src` region of a sprite — in its own texture's units, as the
/// u/v/width/height arguments are — stretched over `w` × `h`.
pub fn blit_sprite_region(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    src: [f32; 4],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
) {
    if let Some(quad) = GuiQuad::packed(atlas, sprite) {
        let size = [quad.native.w as f32, quad.native.h as f32];
        quad.crop(size, src).draw(batch, [x, y, w, h], color);
    }
}
fn draw_scaling(
    batch: &mut HudBatch,
    quad: GuiQuad<'_>,
    scaling: Scaling,
    [x, y, w, h]: [f32; 4],
    color: u32,
) {
    match scaling {
        Scaling::Stretch => quad.draw(batch, [x, y, w, h], color),
        Scaling::NineSlice(n) => draw_nine_slice(batch, quad, n, [x, y, w, h], color),
        Scaling::Tile { width, height } => {
            let size = [width as f32, height as f32];
            if size[0] > 0.0 && size[1] > 0.0 {
                tile(
                    batch,
                    quad,
                    size,
                    [0.0, 0.0, size[0], size[1]],
                    [x, y, w, h],
                    color,
                );
            }
        }
    }
}
fn draw_nine_slice(
    batch: &mut HudBatch,
    quad: GuiQuad<'_>,
    n: NineSlice,
    [x, y, w, h]: [f32; 4],
    color: u32,
) {
    let size = [n.width as f32, n.height as f32];
    let [sw, sh] = size;
    let [l, t, rr, b] = n.border.map(|v| v as f32);
    let (half_w, half_h) = ((w / 2.0).floor(), (h / 2.0).floor());
    let (l, rr, t, b) = (l.min(half_w), rr.min(half_w), t.min(half_h), b.min(half_h));
    // blitSprite(sprite, width, height, textureX, textureY, x, y, w, h).
    let part = |batch: &mut HudBatch, tx: f32, ty: f32, dst: [f32; 4]| {
        if dst[2] != 0.0 && dst[3] != 0.0 {
            quad.crop(size, [tx, ty, dst[2], dst[3]])
                .draw(batch, dst, color);
        }
    };
    // blitNineSliceInnerSegment.
    let inner = |batch: &mut HudBatch, dst: [f32; 4], src: [f32; 4]| {
        if dst[2] <= 0.0 || dst[3] <= 0.0 {
            return;
        }
        if n.stretch_inner {
            quad.crop(size, src).draw(batch, dst, color);
        } else {
            tile(batch, quad, size, src, dst, color);
        }
    };
    if w == sw && h == sh {
        part(batch, 0.0, 0.0, [x, y, w, h]);
        return;
    }
    if h == sh {
        part(batch, 0.0, 0.0, [x, y, l, h]);
        inner(batch, [x + l, y, w - rr - l, h], [l, 0.0, sw - rr - l, sh]);
        part(batch, sw - rr, 0.0, [x + w - rr, y, rr, h]);
        return;
    }
    if w == sw {
        part(batch, 0.0, 0.0, [x, y, w, t]);
        inner(batch, [x, y + t, w, h - b - t], [0.0, t, sw, sh - b - t]);
        part(batch, 0.0, sh - b, [x, y + h - b, w, b]);
        return;
    }
    let (cw, ch) = (w - rr - l, h - b - t);
    let (scw, sch) = (sw - rr - l, sh - b - t);
    part(batch, 0.0, 0.0, [x, y, l, t]);
    inner(batch, [x + l, y, cw, t], [l, 0.0, scw, t]);
    part(batch, sw - rr, 0.0, [x + w - rr, y, rr, t]);
    part(batch, 0.0, sh - b, [x, y + h - b, l, b]);
    inner(batch, [x + l, y + h - b, cw, b], [l, sh - b, scw, b]);
    part(batch, sw - rr, sh - b, [x + w - rr, y + h - b, rr, b]);
    inner(batch, [x, y + t, l, ch], [0.0, t, l, sch]);
    inner(batch, [x + l, y + t, cw, ch], [l, t, scw, sch]);
    inner(batch, [x + w - rr, y + t, rr, ch], [sw - rr, t, rr, sch]);
}
/// Repeat a whole texture with each copy drawn `size` GUI pixels square.
pub fn tiled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size: f32,
    color: u32,
) {
    tiled_sized(batch, atlas, sprite, x, y, w, h, [size, size], color);
}
/// Repeat a texture using its width and height in GUI pixels.
pub fn tiled_sized(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size: [f32; 2],
    color: u32,
) {
    let Some(r) = atlas.sprites.get(sprite).copied() else {
        return;
    };
    tile(
        batch,
        GuiQuad::native(r),
        size,
        [0.0, 0.0, size[0], size[1]],
        [x, y, w, h],
        color,
    );
}
/// Text drawn at `scale` times its size (a scaled pose).
pub fn text_scaled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    x: f32,
    y: f32,
    scale: f32,
    color: u32,
) {
    let start = batch.vertices.len();
    batch.text_styled(atlas, text, 0.0, 0.0, color, true);
    for v in &mut batch.vertices[start..] {
        v.pos = [x + v.pos[0] * scale, y + v.pos[1] * scale];
    }
}
pub fn hovered(cursor: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> bool {
    cursor.0 >= x && cursor.0 < x + w && cursor.1 >= y && cursor.1 < y + h
}
/// `TextAlignment.CENTER.calculateLeft` at the box's integer centre:
/// `x + w / 2 - width / 2`. Flooring `(w - width) / 2` sits odd-width labels
/// one pixel left of vanilla when `w` is even.
fn centered_left(x: f32, w: f32, width: f32) -> f32 {
    x + (w / 2.0).floor() - (width / 2.0).floor()
}

/// Centered text with a shadow, for titles and lines of text, which vanilla
/// never scrolls: one wider than `w` keeps the characters that fit. Widget
/// labels go through [`scrolling_text`] instead, as vanilla's do.
pub fn centered_text(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    x: f32,
    y: f32,
    w: f32,
    color: u32,
) {
    let text = text.resolved();
    let width = atlas.font.width_text(&text);
    if width <= w {
        batch.text_styled(atlas, &text, centered_left(x, w, width), y, color, true);
    } else {
        // Clip by characters: vanilla clips nothing here, but a title is as
        // wide as the window.
        let mut shown = Text::empty();
        let mut used = 0.0;
        for (i, (c, s)) in text.chars().enumerate() {
            used += atlas.font.advance(c, s);
            if used > w - 2.0 {
                break;
            }
            shown.push(text.slice(i, i + 1));
        }
        batch.text_styled(atlas, &shown, x + 1.0, y, color, true);
    }
}
/// `ActiveTextCollector.defaultScrollingHelper`'s slide: a label `overflow`
/// pixels too wide moves from its end back to its start and out again, one
/// sine period every `max(overflow * 0.5, 3)` seconds of `Util.getMillis`.
fn scroll_offset(overflow: f32, now_ms: i64) -> f64 {
    let period = (f64::from(overflow) * 0.5).max(3.0);
    let seconds = now_ms as f64 / 1000.0;
    let phase = (std::f64::consts::TAU * seconds / period).cos();
    let pos = (std::f64::consts::FRAC_PI_2 * phase).sin() / 2.0 + 0.5;
    f64::from(overflow) * pos
}

/// Where an overflowing label's left edge is drawn: `left - (int) pos`.
fn scrolled_left(left: f32, overflow: f32, now_ms: i64) -> f32 {
    left - scroll_offset(overflow, now_ms) as i32 as f32
}

/// A widget's label as `AbstractWidget.extractScrollingStringOverContents`
/// draws it, at `now_ms`: centred between `left` and `right` when it fits,
/// else drawn from the left and slid (`defaultScrollingHelper`) inside the
/// widget's box. `y` is the label's top line.
pub fn scrolling_text_at(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    y: f32,
    now_ms: i64,
    color: u32,
) {
    // `acceptScrollingWithDefaultCenter`: `centerX = (left + right) / 2`.
    let center_x = left + ((right - left) / 2.0).floor();
    scrolling_text_around_at(
        batch, atlas, text, center_x, left, right, top, bottom, y, now_ms, color,
    );
}

/// [`scrolling_text_at`] around an explicit `center_x`
/// (`ActiveTextCollector.acceptScrolling`, which `SpriteIconButton.TextAndIcon`
/// calls with the button's middle): a label that fits is centred on `center_x`
/// moved as far as it must to stay between `left` and `right`
/// (`Mth.clamp(centerX, left + lineWidth / 2, right - lineWidth / 2)`), so
/// beside an icon it ends where the icon's room begins. A wider one is drawn
/// from the left and slid inside the box.
pub fn scrolling_text_around_at(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    center_x: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    y: f32,
    now_ms: i64,
    color: u32,
) {
    scrolling_text_around_offset_at(
        batch,
        atlas,
        text,
        center_x,
        left,
        right,
        top,
        bottom,
        y,
        [0.0, 0.0],
        now_ms,
        color,
    );
}

fn scrolling_text_around_offset_at(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    center_x: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    y: f32,
    [dx, dy]: [f32; 2],
    now_ms: i64,
    color: u32,
) {
    let text = text.resolved();
    let width = atlas.font.width_text(&text);
    let room = right - left;
    if width <= room {
        let half = (width / 2.0).floor();
        let text_x = center_x.max(left + half).min(right - half);
        batch.text_styled(atlas, &text, text_x - half + dx, y + dy, color, true);
        return;
    }
    // Scissored to the widget: what does not fit is read as the label
    // slides, never dropped.
    let start = batch.vertices.len();
    batch.text_styled(
        atlas,
        &text,
        scrolled_left(left, width - room, now_ms) + dx,
        y + dy,
        color,
        true,
    );
    batch.clip_since(start, left, top, right, bottom);
}

/// [`scrolling_text_at`] at `Util.getMillis`.
pub fn scrolling_text(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    y: f32,
    color: u32,
) {
    scrolling_text_at(
        batch,
        atlas,
        text,
        left,
        right,
        top,
        bottom,
        y,
        crate::hud_overlays::now_ms(),
        color,
    );
}

/// `MenuTabBar.MenuTabButton.renderLabel` for the tab at `x, y`: its label
/// inside the tab less 1 px on each side, from the tab's top when selected
/// and 3 px lower when not (`acceptScrollingWithDefaultCenter`, so one wider
/// than the tab slides instead of running into the next tab). White, gray
/// for an inactive tab (`WithInactiveMessage`).
pub fn menu_tab_label(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    label: &Text,
    (x, y, width, height): (f32, f32, f32, f32),
    selected: bool,
    active: bool,
    now_ms: i64,
) {
    let top = y + if selected { 0.0 } else { 3.0 };
    let bottom = y + height;
    scrolling_text_at(
        batch,
        atlas,
        label,
        x + 1.0,
        x + width - 1.0,
        top,
        bottom,
        // defaultScrollingHelper: `(top + bottom - lineHeight) / 2 + 1`.
        ((top + bottom - 9.0) / 2.0).floor() + 1.0,
        now_ms,
        if active { u32::MAX } else { 0xFFA0_A0A0 },
    );
}

/// Custom GUI atlas sprites and label-only offset for [`button_with_sprites`].
#[derive(Clone, Copy, Debug)]
pub struct CustomButtonSprites<'a> {
    /// Sprite drawn when active and neither hovered nor focused, and fallback when a state
    /// override is absent or unknown in the GUI atlas.
    pub normal: &'a str,
    /// Optional override when active and hovered or focused.
    pub highlighted: Option<&'a str>,
    /// Optional override when inactive.
    pub disabled: Option<&'a str>,
    /// Label-only offset `[dx, dy]` in GUI pixels; ignored if either coordinate is non-finite.
    pub label_offset: [f32; 2],
}

/// Button (AbstractButton): nine-slice sprite plus the centred label.
pub fn button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &Text,
    active: bool,
    hover: bool,
) {
    button_as(batch, atlas, x, y, w, h, label, active, hover, |rect| {
        crate::widgets::Narratable::button(label.plain(), rect, active)
    });
}

/// Button with optional custom GUI atlas sprites and label-only offset.
pub fn button_with_sprites(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    active: bool,
    hover: bool,
    sprites: Option<CustomButtonSprites<'_>>,
) {
    button_with_room_and_sprites(
        batch,
        atlas,
        rect,
        label,
        active,
        hover,
        false,
        0.0,
        None,
        sprites,
        crate::hud_overlays::now_ms(),
        |rect| crate::widgets::Narratable::button(label.plain(), rect, active),
    );
}
/// A [`button`] with a job on its screen: its controller button and glyph come from `action`, so
/// a new screen gets them by drawing this for its Done, Back, Cancel or Apply.
pub fn action_button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    action: crate::widgets::Action,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &Text,
    active: bool,
    hover: bool,
) {
    focused_button(
        batch,
        atlas,
        [x, y, w, h],
        label,
        active,
        hover,
        false,
        Some(action),
        None,
    );
}
/// A [`button`] that vanilla narrates as another widget (a `CycleButton`, a
/// `LockIconButton`): `narration` builds what it records from its rectangle,
/// and only while the narrator records.
pub fn button_as(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &Text,
    active: bool,
    hover: bool,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    button_with_room(
        batch,
        atlas,
        [x, y, w, h],
        label,
        active,
        hover,
        false,
        0.0,
        None,
        narration,
    );
}
/// A button with optional keyboard focus, controller action and agent-facing id.
/// `AbstractWidget.handleCursor` tests hover, not `isHoveredOrFocused`.
pub fn focused_button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    active: bool,
    hover: bool,
    focused: bool,
    action: Option<crate::widgets::Action>,
    id: Option<&'static str>,
) {
    let room = if let Some(action) = action {
        crate::widgets::declare_action(action, rect, active);
        if active {
            crate::widgets::action_glyph_room()
        } else {
            0.0
        }
    } else {
        0.0
    };
    button_with_room(
        batch,
        atlas,
        rect,
        label,
        active,
        hover,
        focused,
        room,
        id,
        |rect| crate::widgets::Narratable::button(label.plain(), rect, active),
    );
}
/// A button whose label keeps `room` free at its left.
fn button_with_room(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    active: bool,
    hover: bool,
    focused: bool,
    room: f32,
    id: Option<&'static str>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    button_with_room_and_sprites(
        batch,
        atlas,
        rect,
        label,
        active,
        hover,
        focused,
        room,
        id,
        None,
        crate::hud_overlays::now_ms(),
        narration,
    );
}

fn button_with_room_and_sprites(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [x, y, w, h]: [f32; 4],
    label: &Text,
    active: bool,
    hover: bool,
    focused: bool,
    room: f32,
    id: Option<&'static str>,
    sprites: Option<CustomButtonSprites<'_>>,
    now_ms: i64,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    let plain = label.plain();
    crate::widgets::record_focused(
        id,
        &plain,
        [x, y, w, h],
        active,
        crate::widgets::Kind::Button,
        focused,
    );
    // An icon button has no label to record, and A presses it all the same.
    if active && plain.trim().is_empty() {
        crate::widgets::target([x, y, w, h]);
    }
    crate::widgets::narratable(|| narration([x, y, w, h]).hovered(hover || focused));
    crate::widgets::widget_cursor(hover, active);
    let custom_rect = sprites.and_then(|custom| {
        let state_override = if !active {
            custom.disabled
        } else if hover || focused {
            custom.highlighted
        } else {
            None
        };
        state_override
            .and_then(|name| atlas.sprites.get(name))
            .or_else(|| atlas.sprites.get(custom.normal))
            .copied()
    });
    if let Some(rect) = custom_rect {
        batch.rect_uv(x, y, w, h, rect, u32::MAX);
    } else {
        let sprite = if !active {
            "gui/sprites/widget/button_disabled"
        } else if hover || focused {
            "gui/sprites/widget/button_highlighted"
        } else {
            "gui/sprites/widget/button"
        };
        nine_slice(batch, atlas, sprite, x, y, w, h, u32::MAX);
    }
    let color = if active {
        rgba(255, 255, 255, 255)
    } else {
        rgba(160, 160, 160, 255)
    };
    let label_offset = sprites
        .map(|custom| custom.label_offset)
        .filter(|[dx, dy]| dx.is_finite() && dy.is_finite())
        .unwrap_or([0.0, 0.0]);
    // Centred on the button, as the title's are, and only moved out from under a glyph.
    scrolling_text_around_offset_at(
        batch,
        atlas,
        label,
        x + (w / 2.0).floor(),
        x + 2.0 + room,
        x + w - 2.0,
        y,
        y + h,
        y + ((h - 8.0) / 2.0).floor(),
        label_offset,
        now_ms,
        color,
    );
}
/// AbstractSliderButton: track, 8px handle at `value` (0..1) and the label.
pub fn slider(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    label: &Text,
    value: f32,
    hover: bool,
    active: bool,
    dragging: bool,
) {
    slider_ext(
        batch, atlas, x, y, w, label, value, hover, false, false, active, dragging, None,
    );
}

/// `AbstractSliderButton.extractWidgetRenderState`: track, 8px handle at `value` (0..1),
/// with support for keyboard focus and `canChangeValue`.
pub fn slider_ext(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    label: &Text,
    value: f32,
    hover: bool,
    focused: bool,
    can_change_value: bool,
    active: bool,
    dragging: bool,
    id: Option<&'static str>,
) {
    let kind = crate::widgets::Kind::Slider {
        value,
        track: [x + 4.0, w - 8.0],
    };
    // The control socket's widget tree (`ui`): its label and value.
    crate::widgets::record_focused(id, &label.plain(), [x, y, w, 20.0], active, kind, focused);
    crate::widgets::narratable(|| {
        crate::widgets::Narratable::slider(label.plain(), [x, y, w, 20.0], active).hovered(hover)
    });
    if active {
        // A controller's D-pad can focus it (Horizon's controller support).
        crate::widgets::target_as([x, y, w, 20.0], kind);
    }
    let (track, handle) = slider_sprites_ext(hover, active, focused, can_change_value, dragging);
    nine_slice(batch, atlas, track, x, y, w, 20.0, u32::MAX);
    nine_slice(
        batch,
        atlas,
        handle,
        x + (value.clamp(0.0, 1.0) * (w - 8.0)).floor(),
        y,
        8.0,
        20.0,
        u32::MAX,
    );
    let color = if active {
        u32::MAX
    } else {
        rgba(160, 160, 160, 255)
    };
    scrolling_text(
        batch,
        atlas,
        label,
        x + 2.0,
        x + w - 2.0,
        y,
        y + 20.0,
        y + 6.0,
        color,
    );
}
#[cfg(test)]
fn slider_sprites(hover: bool, active: bool, dragging: bool) -> (&'static str, &'static str) {
    slider_sprites_ext(hover, active, false, false, dragging)
}

/// `AbstractSliderButton.getSprite` and `getHandleSprite`: the track outline
/// lights while the slider is focused and its value cannot change
/// (`isActive() && isFocused() && !canChangeValue`), the handle while it is
/// hovered or its value can change (`isActive() && (isHovered || canChangeValue)`).
/// `canChangeValue` is set when the slider is focused with the mouse or Tab and
/// flipped by Enter (`setFocused`, `keyPressed`): Horizon's `can_change_value`
/// for the keyboard, and a drag for the mouse, which focuses it with the value
/// free to change. So a dragged slider keeps its plain track.
fn slider_sprites_ext(
    hover: bool,
    active: bool,
    focused: bool,
    can_change_value: bool,
    dragging: bool,
) -> (&'static str, &'static str) {
    let can_change_value = can_change_value || dragging;
    let track = if active && focused && !can_change_value {
        "gui/sprites/widget/slider_highlighted"
    } else {
        "gui/sprites/widget/slider"
    };
    let handle = if active && (hover || can_change_value) {
        "gui/sprites/widget/slider_handle_highlighted"
    } else {
        "gui/sprites/widget/slider_handle"
    };
    (track, handle)
}
/// Slider value for a click at `cx` (AbstractSliderButton.setValueFromMouse).
pub fn slider_value(x: f32, w: f32, cx: f32) -> f32 {
    ((cx - (x + 4.0)) / (w - 8.0)).clamp(0.0, 1.0)
}
/// Screen.renderMenuBackground: in a world the translucent dark texture,
/// otherwise the dirt-like menu texture, tiled at 32 pixels.
#[horizon_mod_api_macros::replaceable]
pub fn menu_background(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    in_world: bool,
) {
    let sprite = if in_world {
        "gui/inworld_menu_background"
    } else {
        "gui/menu_background"
    };
    if atlas.sprites.contains_key(sprite) {
        // Screen.extractMenuBackgroundTexture: u and v 0.
        batch.pack_blit(
            atlas,
            sprite,
            [x, y, w, h],
            [0.0, 0.0, w, h],
            [32.0, 32.0],
            u32::MAX,
            |batch| tiled(batch, atlas, sprite, x, y, w, h, 32.0, u32::MAX),
        );
    } else {
        batch.fill(atlas, x, y, w, h, rgba(0, 0, 0, 160));
    }
}

/// `LoadingDotsText.get`.
pub fn loading_dots(millis: u128) -> &'static str {
    ["O o o", "o O o", "o o O", "o O o"][(millis / 300 % 4) as usize]
}

/// `LoadingDotsWidget` in the middle of `rect`: the message over the moving dots, 28 tall.
pub fn loading_dots_widget(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    message: &Text,
    [x, y, w, h]: [f32; 4],
    millis: u128,
) {
    let mw = atlas.font.width_text(message).ceil();
    let left = (x + (w - mw) / 2.0).trunc();
    let top = (y + (h - 28.0) / 2.0).trunc();
    let centre = left + (mw / 2.0).trunc();
    batch.text_styled(atlas, message, left, top + 2.0, u32::MAX, true);
    let dots = loading_dots(millis);
    let dw = HudBatch::text_width(atlas, dots).ceil();
    let dots_x = centre - (dw / 2.0).trunc();
    batch.text(atlas, dots, dots_x, top + 17.0, 0xFF80_8080, true);
}
/// Header and footer separators of list screens.
pub fn separators(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    header_bottom: f32,
    footer_top: f32,
    in_world: bool,
) {
    let (header, footer) = if in_world {
        (
            "gui/inworld_header_separator",
            "gui/inworld_footer_separator",
        )
    } else {
        ("gui/header_separator", "gui/footer_separator")
    };
    let w = batch.width;
    // AbstractSelectionList.extractListSeparators: u and v 0, a 32 x 2 texture.
    for (sprite, y) in [(header, header_bottom - 2.0), (footer, footer_top)] {
        batch.pack_blit(
            atlas,
            sprite,
            [0.0, y, w, 2.0],
            [0.0, 0.0, w, 2.0],
            [32.0, 2.0],
            u32::MAX,
            |batch| tiled_sized(batch, atlas, sprite, 0.0, y, w, 2.0, [32.0, 2.0], u32::MAX),
        );
    }
}
/// List background between the separators.
pub fn list_background(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    top: f32,
    bottom: f32,
    in_world: bool,
) {
    let sprite = if in_world {
        "gui/inworld_menu_list_background"
    } else {
        "gui/menu_list_background"
    };
    let (w, h) = (batch.width, bottom - top);
    // AbstractSelectionList.extractListBackground: u the list's right edge, v its bottom plus the
    // scroll amount, which these lists don't pass (their native tiles start at 0 too).
    batch.pack_blit(
        atlas,
        sprite,
        [0.0, top, w, h],
        [w, bottom, w, h],
        [32.0, 32.0],
        u32::MAX,
        |batch| tiled(batch, atlas, sprite, 0.0, top, w, h, 32.0, u32::MAX),
    );
}
/// `AbstractScrollArea.scrollerHeight`: `Mth.clamp((height * height) / content, 32, height - 8)`.
/// Java applies the minimum then the maximum, so a list shorter than 40 pixels
/// keeps a thumb of its last 8 pixels instead of panicking as `f32::clamp` does.
fn scroller_height(height: f32, content: f32) -> f32 {
    (height * height / content)
        .trunc()
        .max(32.0)
        .min(height - 8.0)
}
/// The visible scrollbar thumb, shared by painting and pointer input.
pub fn scrollbar_thumb(top: f32, bottom: f32, content: f32, scroll: f32) -> Option<(f32, f32)> {
    let height = bottom - top;
    if content <= height {
        return None;
    }
    let bar = scroller_height(height, content).floor();
    let y = top + ((scroll / (content - height)) * (height - bar)).floor();
    Some((y, bar))
}

/// `AbstractScrollArea`'s scrolling of a list `top..bottom` holding `content`
/// pixels: the amount, the mouse wheel and the held scrollbar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scroll {
    pub amount: f32,
    /// The pointer's last y while the scrollbar is held (`scrolling`).
    held: Option<f32>,
}
impl Scroll {
    fn max(top: f32, bottom: f32, content: f32) -> f32 {
        (content - (bottom - top)).max(0.0)
    }
    /// `setScrollAmount`: kept within the content.
    pub fn clamp(&mut self, top: f32, bottom: f32, content: f32) {
        self.amount = self.amount.clamp(0.0, Self::max(top, bottom, content));
    }
    /// `mouseScrolled`: `rate` pixels per wheel step.
    pub fn wheel(&mut self, delta: f32, rate: f32, top: f32, bottom: f32, content: f32) {
        self.amount -= delta * rate;
        self.clamp(top, bottom, content);
    }
    /// `updateScrolling`: a press on the scrollbar column at `bar_x` (when
    /// there is something to scroll) holds it.
    pub fn press(
        &mut self,
        (x, y): (f32, f32),
        bar_x: f32,
        top: f32,
        bottom: f32,
        content: f32,
    ) -> bool {
        let over = x >= bar_x && x <= bar_x + 6.0 && y >= top && y < bottom;
        self.held = (over && Self::max(top, bottom, content) > 0.0).then_some(y);
        self.held.is_some()
    }
    pub fn held(&self) -> bool {
        self.held.is_some()
    }
    /// `mouseDragged` while held: above or below the list jumps to an end,
    /// otherwise the thumb follows the pointer.
    pub fn drag(&mut self, y: f32, top: f32, bottom: f32, content: f32) {
        let Some(last) = self.held else { return };
        let max = Self::max(top, bottom, content);
        if y < top {
            self.amount = 0.0;
        } else if y > bottom {
            self.amount = max;
        } else {
            let height = bottom - top;
            let bar = scroller_height(height, content);
            self.amount += (y - last) * (max.max(1.0) / (height - bar)).max(1.0);
        }
        self.clamp(top, bottom, content);
        self.held = Some(y);
    }
    /// `onRelease`.
    pub fn release(&mut self) {
        self.held = None;
    }
}

/// Vertical scroll bar of a list (AbstractScrollArea): the sprites, and the
/// list is registered for the controller's focus (`widgets::scroll_area`).
pub fn scrollbar(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    top: f32,
    bottom: f32,
    content: f32,
    scroll: f32,
) {
    if content > bottom - top {
        crate::widgets::scroll_area(
            [0.0, top, x + 6.0, bottom - top],
            scroll,
            content - (bottom - top),
        );
    }
    scrollbar_sprites(batch, atlas, x, top, bottom, content, scroll);
}

/// The scroll bar's background and scroller sprites.
pub fn scrollbar_sprites(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    top: f32,
    bottom: f32,
    content: f32,
    scroll: f32,
) {
    let Some((y, bar)) = scrollbar_thumb(top, bottom, content, scroll) else {
        return;
    };
    let height = bottom - top;
    nine_slice(
        batch,
        atlas,
        "gui/sprites/widget/scroller_background",
        x,
        top,
        6.0,
        height,
        u32::MAX,
    );
    nine_slice(
        batch,
        atlas,
        "gui/sprites/widget/scroller",
        x,
        y,
        6.0,
        bar,
        u32::MAX,
    );
}

/// Screen tooltip (DefaultTooltipPositioner + TooltipRenderUtil): the
/// background and frame sprites around the lines, beside the cursor.
pub fn tooltip(batch: &mut HudBatch, atlas: &HudAtlas, lines: &[Text], cursor: (f32, f32)) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let mut x = cursor.0 + 12.0;
    let mut y = cursor.1 - 12.0;
    if x + w > batch.width {
        x = (x - 24.0 - w).max(4.0);
    }
    if y + h + 3.0 > batch.height {
        y = batch.height - h - 3.0;
    }
    tooltip_box(batch, atlas, lines, x, y, w, h);
}
/// `WidgetTooltipHolder.createTooltipPositioner` for a hovered widget
/// (`MenuTooltipPositioner`): the tooltip follows the pointer's x and keeps
/// 3 to 5 px from the widget at `rect`.
pub fn tooltip_menu(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    cursor: (f32, f32),
    rect: [f32; 4],
) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let (x, y) = menu_tooltip_position(
        (batch.width as i32, batch.height as i32),
        (cursor.0 as i32, cursor.1 as i32),
        rect.map(|v| v as i32),
        (w.ceil() as i32, h.ceil() as i32),
    );
    tooltip_box(batch, atlas, lines, x as f32, y as f32, w, h);
}
/// `BelowOrAboveWidgetTooltipPositioner.positionTooltip`: a keyboard-focused widget's tooltip.
pub fn tooltip_focused(batch: &mut HudBatch, atlas: &HudAtlas, lines: &[Text], rect: [f32; 4]) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let (x, y) = focused_tooltip_position(
        (batch.width as i32, batch.height as i32),
        rect.map(|v| v as i32),
        (w.ceil() as i32, h.ceil() as i32),
    );
    tooltip_box(batch, atlas, lines, x as f32, y as f32, w, h);
}

/// `BelowOrAboveWidgetTooltipPositioner.positionTooltip`: below, or above when it does not fit.
fn focused_tooltip_position(screen: (i32, i32), rect: [i32; 4], size: (i32, i32)) -> (i32, i32) {
    let [left, top, width, height] = rect;
    let mut x = left + 3;
    let mut y = top + height + 4;
    if y + size.1 + 3 > screen.1 {
        y = top - size.1 - 4;
    }
    if x + size.0 > screen.0 {
        x = (left + width - size.0 - 3).max(4);
    }
    (x, y)
}

/// A widget's tooltip while the controller's focus is on it (Horizon's: vanilla has no gamepad
/// input, and the hidden pointer mid-widget would put it over the widget).
pub fn tooltip_under(batch: &mut HudBatch, atlas: &HudAtlas, lines: &[Text], rect: [f32; 4]) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let (x, y) = tooltip_under_position((batch.width, batch.height), rect, (w, h));
    tooltip_box(batch, atlas, lines, x, y, w, h);
}
/// Where `tooltip_under` puts lines of `size`: the frame's top left a pixel under the widget's
/// bottom left, over the widget when the screen ends first, and always on the screen.
fn tooltip_under_position(screen: (f32, f32), rect: [f32; 4], size: (f32, f32)) -> (f32, f32) {
    // The frame reaches this far past the lines on every side.
    const FRAME: f32 = 4.0;
    let [x, y, _, height] = rect;
    let right = screen.0 - size.0 - FRAME;
    let below = y + height + 1.0 + FRAME;
    let top = if below + size.1 + FRAME <= screen.1 {
        below
    } else {
        y - 1.0 - FRAME - size.1
    };
    ((x + FRAME).min(right).max(FRAME), top.max(FRAME))
}
/// `MenuTooltipPositioner.positionTooltip`: the tooltip's top left with the
/// pointer at `cursor`, the widget it belongs to at `rect`, and the screen.
/// `MARGIN` 5 and `MOUSE_OFFSET_X` 12 on the horizontal, and the
/// `MAX_OVERLAP_WITH_WIDGET` 3 and `MAX_DISTANCE_TO_WIDGET` 5 of the vertical
/// offset from the widget's top or bottom edge.
pub fn menu_tooltip_position(
    screen: (i32, i32),
    cursor: (i32, i32),
    rect: [i32; 4],
    size: (i32, i32),
) -> (i32, i32) {
    let [_, y, _, height] = rect;
    let height = height.max(1);
    let mut pos = (cursor.0 + 12, cursor.1);
    if pos.0 + size.0 > screen.0 - 5 {
        pos.0 = (cursor.0 - 12 - size.0).max(9);
    }
    pos.1 += 3;
    // `bottom() + 3 + getOffset(0, 0, height)` is the widget's edge, `height`
    // further down; below that the tooltip goes under it, else over it.
    let below = size.1 + 6;
    if y + 2 * height + below <= screen.1 - 5 {
        pos.1 += widget_offset(pos.1, y, height);
    } else {
        pos.1 -= below + widget_offset(pos.1, y + height, height);
    }
    pos
}
/// `MenuTooltipPositioner.getOffset`: how far the tooltip goes past the
/// widget's top (or bottom) edge, `height - 3` (`MAX_OVERLAP_WITH_WIDGET`)
/// with the pointer on the edge, down to `MAX_DISTANCE_TO_WIDGET` 5 a whole
/// height away. The distance over the height is a float division (`i2f`,
/// `fdiv` in 26.3's bytecode), so the offset moves smoothly with the pointer;
/// then `Mth.lerp` and Java's float rounding.
fn widget_offset(at: i32, edge: i32, height: i32) -> i32 {
    let distance = (at - edge).unsigned_abs().min(height as u32) as f32;
    let start = (height - 3) as f32;
    horizon_core::jmath::round_f32(start + distance / height as f32 * (5.0 - start))
}
/// `GuiGraphicsExtractor.tooltip` of plain lines (`linesBeforeExtraSpace` 0): 10 a line, less 2.
/// Only an item's tooltip has 2 more pixels under its first line.
fn tooltip_size(atlas: &HudAtlas, lines: &[Text]) -> (f32, f32) {
    let w = lines
        .iter()
        .map(|l| atlas.font.width_text(l))
        .fold(0.0, f32::max);
    (w, 10.0 * lines.len() as f32 - 2.0)
}
/// `TooltipRenderUtil.getBackgroundSprite` and `getFrameSprite` of a tooltip style
/// (`<namespace>:<path>`): `tooltip/<path>_background` and `tooltip/<path>_frame` in the style's
/// namespace, named as the GUI atlas packs them.
pub fn tooltip_style_sprites(namespace: &str, path: &str) -> [String; 2] {
    let prefix = match namespace {
        "minecraft" => String::new(),
        namespace => format!("{namespace}:"),
    };
    ["background", "frame"].map(|part| format!("{prefix}gui/sprites/tooltip/{path}_{part}"))
}
/// `TooltipRenderUtil.renderTooltipBackground`: the background sprite, then the frame sprite,
/// each drawn by `blitSprite` (nine-sliced as its `gui.scaling` says, stretched without it)
/// 12 pixels out from the tooltip's contents `[x, y, w, h]` (`PADDING` 3 and `MARGIN` 9 on
/// every side). Whether the atlas has both sprites; one that lacks either draws nothing.
pub fn tooltip_sprites(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [background, frame]: [&str; 2],
    [x, y, w, h]: [f32; 4],
) -> bool {
    if ![background, frame]
        .iter()
        .all(|sprite| atlas.sprites.contains_key(*sprite))
    {
        return false;
    }
    for sprite in [background, frame] {
        blit_sprite(
            batch,
            atlas,
            sprite,
            x - 12.0,
            y - 12.0,
            w + 24.0,
            h + 24.0,
            u32::MAX,
        );
    }
    true
}
/// Vanilla's tooltip panel round content at `rect` (`TooltipRenderUtil`): its background and
/// frame sprites, from the resource packs, reaching 12 GUI pixels out. For anything drawn as a
/// tooltip that isn't lines of text beside the cursor.
pub fn tooltip_panel(batch: &mut HudBatch, atlas: &HudAtlas, rect: [f32; 4]) {
    tooltip_sprites(
        batch,
        atlas,
        [
            "gui/sprites/tooltip/background",
            "gui/sprites/tooltip/frame",
        ],
        rect,
    );
}
fn tooltip_box(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) {
    crate::widgets::frame_tooltip(lines);
    tooltip_panel(batch, atlas, [x, y, w, h]);
    let mut ly = y;
    for line in lines {
        batch.text_styled(atlas, line, x, ly, u32::MAX, true);
        ly += 10.0;
    }
}

/// The EditBox text field.
#[derive(Clone, Debug)]
pub struct EditBox {
    /// The text, cursor, selection anchor, maximum length and whether line breaks are kept (a
    /// book page's `MultiLineEditBox`): the editing core mods' text fields share. Its fields
    /// read and write through the box (`edit_box.value`).
    pub edit: mod_api::client::widgets::TextEdit,
    display: usize,
    pub bordered: bool,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub focused: bool,
    focused_at: Instant,
    /// Grey completion shown after the text (EditBox.setSuggestion).
    pub suggestion: Option<String>,
    pub text_color: u32,
    /// `EditBox.setCentered`: the text starts in the middle of the box's
    /// width, not at its left edge (`BookSignScreen`'s title).
    pub centered: bool,
    /// `EditBox.textColorUneditable`: the colour of a box `setEditable(false)`
    /// made read-only, which still shows its value and caret.
    pub text_color_uneditable: u32,
    /// `EditBox.isEditable`: a read-only box keeps the focus, the caret keys
    /// and copy, but takes no typed text, Backspace/Delete or paste (`AnvilScreen`
    /// sets it by its input slot).
    pub editable: bool,
    /// `getMessage`: what the narrator calls the box ("<message> edit box:
    /// <value>").
    pub message: String,
    /// `EditBox.setInvertHighlightedTextColor`: a selection draws its text
    /// inverted (the default) or in the box's own colour (`AnvilScreen`).
    pub invert_highlighted_text_color: bool,
    /// Where a borderless box drawn in a frame of its own focuses: a controller's outline goes
    /// round the frame, not over the text.
    pub frame: Option<[f32; 4]>,
}
/// The focused text field of a screen that keeps its values as `String`s
/// (the world list's search, world names, seeds, and the server screens): the `EditBox` state that
/// outlives a frame, its cursor, selection and scroll.
#[derive(Clone, Debug)]
pub struct Caret {
    field: Option<crate::clipboard::FieldId>,
    edit: EditBox,
    /// The last click's time and field, for double clicks.
    last_click: Option<(Instant, crate::clipboard::FieldId)>,
    /// The button is held since a press on the field (`onDrag`).
    held: bool,
}
impl Default for Caret {
    fn default() -> Self {
        Self {
            field: None,
            edit: EditBox::new(0.0, 0.0, 200.0, 20.0),
            last_click: None,
            held: false,
        }
    }
}
impl Caret {
    /// The box for field `id` holding `value`. A field newly focused, or
    /// whose value changed elsewhere, starts with its cursor at the end.
    fn sync(&mut self, id: crate::clipboard::FieldId, value: &str, max: usize) -> &mut EditBox {
        self.edit.max_length = max;
        if self.field != Some(id) || self.edit.value != value {
            self.edit.value = value.to_owned();
            self.edit.move_cursor_to_end(false);
            if self.field != Some(id) {
                self.edit.display = 0;
                self.field = Some(id);
            }
        }
        &mut self.edit
    }
    /// Edit field `id`'s `value` through its box; the value is written back.
    pub fn edit<R>(
        &mut self,
        id: crate::clipboard::FieldId,
        value: &mut String,
        max: usize,
        f: impl FnOnce(&mut EditBox) -> R,
    ) -> R {
        let edit = self.sync(id, value, max);
        let result = f(edit);
        value.clone_from(&edit.value);
        result
    }
    /// A press on field `id` at GUI `x` (`EditBox.onClick`): a second press
    /// within 250 ms is a double click (`MouseHandler`).
    pub fn press(
        &mut self,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &mut String, usize),
        rect: [f32; 4],
        x: f32,
        shift: bool,
    ) {
        let now = Instant::now();
        let double = self
            .last_click
            .is_some_and(|(at, field)| field == id && now.duration_since(at).as_millis() < 250);
        self.last_click = Some((now, id));
        self.held = true;
        self.edit(id, value, max, |edit| {
            [edit.x, edit.y, edit.width, edit.height] = rect;
            edit.click(atlas, x, shift, double);
        });
    }
    /// The pointer moved with the button held after a press on field `id`.
    pub fn drag(
        &mut self,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &mut String, usize),
        x: f32,
    ) {
        if self.held && self.last_click.is_some_and(|(_, field)| field == id) {
            self.edit(id, value, max, |edit| edit.drag_to(atlas, x));
        }
    }
    /// The button was released: drags no longer select.
    pub fn release(&mut self) {
        self.held = false;
    }
    /// Draw field `id` at `rect`: the focused one with its caret, the others
    /// showing the end of their text.
    pub fn draw(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        rect: [f32; 4],
        focused: bool,
        focused_at: Instant,
    ) {
        self.draw_color(
            batch,
            atlas,
            (id, value, max),
            rect,
            focused,
            focused_at,
            rgba(224, 224, 224, 255),
        );
    }
    /// [`Self::draw`] with the pointer's hover over the field
    /// (`EditBox.handleCursor`, as [`EditBox::draw_hovered`]).
    pub fn draw_hovered(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        rect: [f32; 4],
        focused: bool,
        focused_at: Instant,
        hovered: bool,
    ) {
        self.draw_color_hovered(
            batch,
            atlas,
            (id, value, max),
            rect,
            focused,
            focused_at,
            rgba(224, 224, 224, 255),
            hovered,
        );
    }
    /// [`Self::draw`] with the text in `color` (`EditBox.setTextColor`): the
    /// settings tab turns an invalid Realm name red.
    pub fn draw_color(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        rect: [f32; 4],
        focused: bool,
        focused_at: Instant,
        color: u32,
    ) {
        self.draw_color_hovered(
            batch,
            atlas,
            (id, value, max),
            rect,
            focused,
            focused_at,
            color,
            false,
        );
    }
    /// [`Self::draw_color`] with the pointer's hover over the field.
    pub fn draw_color_hovered(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        rect: [f32; 4],
        focused: bool,
        focused_at: Instant,
        color: u32,
        hovered: bool,
    ) {
        let mut idle;
        let edit = if focused {
            self.sync(id, value, max)
        } else {
            idle = EditBox::new(0.0, 0.0, 0.0, 0.0);
            idle.max_length = max;
            idle.set_value(value);
            &mut idle
        };
        [edit.x, edit.y, edit.width, edit.height] = rect;
        edit.focused = focused;
        edit.text_color = color;
        if edit.focused_at < focused_at {
            edit.focused_at = focused_at;
        }
        edit.draw_hovered(batch, atlas, None, hovered);
    }
}

/// `EditBox.extractWidgetRenderState` for Horizon's append-only fields,
/// unbordered and with the cursor at the end: the text from (x, y), the
/// highlight when Select All covers the value (`invert_text` as
/// `setInvertHighlightedTextColor`), and the cursor, blinking from when the
/// field took the focus (`TextCursorUtils.isCursorVisible`): an underscore,
/// or a bar once the value is `max_chars` long. `shadow` is `setTextShadow`.
pub fn append_field(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    value: &str,
    (x, y, width): (f32, f32, f32),
    (color, shadow): (u32, bool),
    max_chars: usize,
    selected: bool,
    invert_text: bool,
    focused_ms: u128,
) {
    let mut cursor_x = x;
    if !value.is_empty() {
        batch.text(atlas, value, x, y, color, shadow);
        cursor_x += HudBatch::text_width(atlas, value) + 1.0;
    }
    let insert = utf16_len(value) >= max_chars;
    if insert {
        cursor_x -= 1.0;
    }
    if selected && !value.is_empty() {
        let right = x + width;
        let (x0, x1) = (cursor_x.min(right), (x - 1.0).min(right));
        batch.text_highlight(atlas, (x1, y - 1.0, x0 - x1, 11.0), invert_text);
    }
    if (focused_ms / 300).is_multiple_of(2) {
        if insert {
            batch.fill(atlas, cursor_x, y - 1.0, 1.0, 11.0, color);
        } else {
            batch.text(atlas, "_", cursor_x, y, color, shadow);
        }
    }
}
// The editing core's helpers, shared with mods' text fields (`mod_api::client::widgets`).
use mod_api::client::widgets::byte_index;
pub use mod_api::client::widgets::{
    char_len, java_whitespace, multiline_word_position, utf16_len, utf16_prefix, word_position,
};
/// `EditBox.deleteWords(dir)` for an append-only field, whose caret is at the
/// end: removes the word in that direction. True when the value changed.
pub fn delete_words(value: &mut String, dir: isize) -> bool {
    let len = char_len(value);
    let to = word_position(value, dir, len);
    if to == len {
        return false;
    }
    value.truncate(byte_index(value, to));
    true
}
impl crate::clipboard::Editable for EditBox {
    fn select_all(&mut self) {
        self.move_cursor_to_end(false);
        self.highlight = 0;
    }
    fn selected_text(&self) -> String {
        self.edit.selected_text()
    }
    fn insert(&mut self, text: &str) -> bool {
        let before = self.value.clone();
        self.insert_text(text);
        self.value != before
    }
}
impl std::ops::Deref for EditBox {
    type Target = mod_api::client::widgets::TextEdit;
    fn deref(&self) -> &Self::Target {
        &self.edit
    }
}
impl std::ops::DerefMut for EditBox {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.edit
    }
}
impl EditBox {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            edit: mod_api::client::widgets::TextEdit::default(),
            display: 0,
            bordered: true,
            x,
            y,
            width,
            height,
            focused: true,
            focused_at: Instant::now(),
            suggestion: None,
            text_color: rgba(224, 224, 224, 255),
            centered: false,
            text_color_uneditable: rgba(112, 112, 112, 255),
            editable: true,
            message: String::new(),
            invert_highlighted_text_color: true,
            frame: None,
        }
    }
    pub fn inner_width(&self) -> f32 {
        if self.bordered {
            self.width - 8.0
        } else {
            self.width
        }
    }
    pub fn text_x(&self) -> f32 {
        if self.bordered { self.x + 4.0 } else { self.x }
    }
    pub fn text_y(&self) -> f32 {
        if self.bordered {
            self.y + ((self.height - 8.0) / 2.0).floor()
        } else {
            self.y
        }
    }
    /// `EditBox.updateTextPosition`: where the text starts, `(width - text
    /// width) / 2` in for a centred box (vanilla's `textX`), else at
    /// `text_x` (4 in from a border).
    pub fn text_start_x(&self, text_width: f32) -> f32 {
        if self.centered {
            self.x + ((self.width - text_width) / 2.0).floor()
        } else {
            self.text_x()
        }
    }
    pub fn reset_blink(&mut self) {
        self.focused_at = Instant::now();
    }
    /// The caret is showing (`EditBox`'s blink, on for 300 ms of every 600).
    pub fn cursor_visible(&self) -> bool {
        self.focused && (self.focused_at.elapsed().as_millis() / 300).is_multiple_of(2)
    }
    /// After the core moved the cursor once: scroll to it and restart the blink, as
    /// `EditBox.moveCursorTo` does.
    fn moved(&mut self) {
        self.scroll_to(self.edit.cursor);
        self.reset_blink();
    }
    pub fn set_value(&mut self, value: &str) {
        self.edit.set_value(value);
        self.moved();
    }
    /// EditBox.insertText: replace the selection, respecting the maximum
    /// length. The limit is in UTF-16 code units, as Java's `String.length()`
    /// counts them.
    pub fn insert_text(&mut self, text: &str) {
        if !self.editable {
            return;
        }
        self.edit.insert_text(text);
        self.moved();
    }
    /// Delete `n` characters (negative: backwards) or the selection. A
    /// read-only box consumes the key without changing its value.
    pub fn delete_chars(&mut self, n: isize) {
        if !self.editable {
            return;
        }
        self.edit.delete_chars(n);
        self.moved();
    }
    pub fn set_cursor(&mut self, pos: usize, select: bool) {
        self.edit.set_cursor(pos, select);
        self.moved();
    }
    pub fn move_cursor_to_end(&mut self, select: bool) {
        self.edit.move_cursor_to_end(select);
        self.moved();
    }
    /// EditBox.findClickedPositionInText: the character boundary under GUI `x`.
    pub fn position_at(&mut self, atlas: &HudAtlas, x: f32) -> usize {
        self.layout(atlas);
        let rest = &self.value[byte_index(&self.value, self.display)..];
        let shown = &rest[..byte_index(rest, atlas.font.fit(rest, self.inner_width()))];
        let start = self.text_start_x(atlas.font.width_text(&Text::literal(shown)));
        let room = (x.floor() - start).min(self.inner_width());
        self.display + atlas.font.fit(rest, room)
    }
    /// EditBox.onClick: the cursor to the pointer, extending the selection
    /// with Shift; a double click selects the word under it (`selectWord`).
    pub fn click(&mut self, atlas: &HudAtlas, x: f32, shift: bool, double: bool) {
        let pos = self.position_at(atlas, x);
        if double {
            let (start, end) = self.edit.word_at(pos);
            self.set_cursor(start, false);
            self.set_cursor(end, true);
        } else {
            self.set_cursor(pos, shift);
        }
    }
    /// `MultilineTextField.selectWordAtCursor` on a book page: the word before
    /// the cursor is selected, its end found past non-whitespace only
    /// (`getWordEndPosition`).
    pub fn select_word_at_cursor(&mut self) {
        let begin = multiline_word_position(&self.value, -1, self.cursor);
        let end = begin
            + self
                .value
                .chars()
                .skip(begin)
                .take_while(|c| !java_whitespace(*c))
                .count();
        self.set_cursor(begin, false);
        self.set_cursor(end, true);
    }
    /// EditBox.onDrag: the selection follows the pointer.
    pub fn drag_to(&mut self, atlas: &HudAtlas, x: f32) {
        let pos = self.position_at(atlas, x);
        self.set_cursor(pos, true);
    }
    fn scroll_to(&mut self, pos: usize) {
        // EditBox.scrollTo without font access is completed in `layout`.
        self.display = self.display.min(char_len(&self.value));
        if pos == self.display && pos > 0 {
            // A cursor on the first shown character steps back about a field's width
            // (`displayPos -= plainSubstrByWidth(value, width, true).length()`): `layout` scrolls
            // forward from the start until the cursor is at the right edge.
            self.display = 0;
        } else if pos < self.display {
            self.display = pos;
        }
    }
    fn layout(&mut self, atlas: &HudAtlas) {
        let len = char_len(&self.value);
        self.display = self.display.min(len);
        let value = &self.edit.value;
        let inner = self.inner_width();
        let visible = |d| atlas.font.fit(&value[byte_index(value, d)..], inner);
        while self.cursor > self.display + visible(self.display) && self.display < len {
            self.display += 1;
        }
        if self.cursor < self.display {
            self.display = self.cursor;
        }
    }
    /// Keyboard editing shared by every text field. Returns true if handled.
    /// Ctrl+A is a [`Self::shortcut`]: the layout says which key is A, and the
    /// key in its US place is Q on French AZERTY.
    pub fn key(&mut self, key: winit::keyboard::KeyCode, ctrl: bool, shift: bool) -> bool {
        use mod_api::client::widgets::EditKey;
        use winit::keyboard::KeyCode as K;
        let key = match key {
            K::Backspace => EditKey::Backspace,
            K::Delete => EditKey::Delete,
            K::ArrowLeft => EditKey::Left,
            K::ArrowRight => EditKey::Right,
            K::Home => EditKey::Home,
            K::End => EditKey::End,
            _ => return false,
        };
        if !self.editable && matches!(key, EditKey::Backspace | EditKey::Delete) {
            return true;
        }
        let handled = self.edit.key(key, ctrl, shift);
        if handled {
            self.moved();
        }
        handled
    }
    /// Ctrl+A/C/V/X (`EditBox.keyPressed`). True when the value changed.
    pub fn shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        use crate::clipboard::EditShortcut;
        if !self.editable {
            match shortcut {
                // EditBox.keyPressed: Cut copies the selection, then does not
                // take it out of a read-only box.
                EditShortcut::Cut => {
                    clipboard.set(&self.selected_text());
                    return false;
                }
                EditShortcut::Paste => return false,
                EditShortcut::SelectAll | EditShortcut::Copy => {}
            }
        }
        let before = self.value.clone();
        crate::clipboard::apply(self, shortcut, clipboard);
        self.reset_blink();
        self.value != before
    }
    /// The first shown character after scrolling to the cursor, and the
    /// milliseconds since the field was focused (the cursor's blink).
    pub fn view_state(&mut self, atlas: &HudAtlas) -> (usize, u64) {
        self.layout(atlas);
        (self.display, self.focused_at.elapsed().as_millis() as u64)
    }
    /// Draw the field; `format` styles the visible text (command colouring).
    pub fn draw(&mut self, batch: &mut HudBatch, atlas: &HudAtlas, format: Option<&Text>) {
        self.draw_hovered(batch, atlas, format, false);
    }
    /// Whether GUI `cursor` is over the field: its frame where it has one
    /// (a borderless box drawn in a frame of its own), else its bounds
    /// (`AbstractWidget.isMouseOver`).
    pub fn hovered_at(&self, cursor: (f32, f32)) -> bool {
        let rect = self
            .frame
            .unwrap_or([self.x, self.y, self.width, self.height]);
        hovered(cursor, rect[0], rect[1], rect[2], rect[3])
    }
    /// [`Self::draw`] with the pointer's hover over the field: a hovered box
    /// asks for the I-beam, or the forbidden sign when it takes no input
    /// (`EditBox.handleCursor`); not hovered asks for nothing.
    pub fn draw_hovered(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        hovered: bool,
    ) {
        let caret = self.cursor_visible();
        self.draw_with_caret_hovered(batch, atlas, format, caret, hovered);
    }
    /// The first character shown (`EditBox.displayPos`): a field kept outside the box (a
    /// mod's) hands back the scroll its last draw answered.
    pub fn set_scroll(&mut self, first: usize) {
        self.display = first.min(char_len(&self.value));
    }
    /// After a draw: the first character shown and the GUI x of each shown character
    /// boundary, from the start of the shown text to its end.
    pub fn shown_edges(&self, atlas: &HudAtlas) -> (usize, Vec<f32>) {
        let rest = &self.value[byte_index(&self.value, self.display)..];
        let shown = atlas.font.fit(rest, self.inner_width());
        let edges = (0..=shown)
            .map(|n| self.text_x() + atlas.font.width(&rest[..byte_index(rest, n)]))
            .collect();
        (self.display, edges)
    }
    /// [`Self::draw`] with the caret's blink decided by the caller: `caret` shows it (when it
    /// is in view) for a field whose blink a mod keeps.
    pub fn draw_with_caret(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        caret: bool,
    ) {
        self.draw_with_caret_hovered(batch, atlas, format, caret, false);
    }
    /// [`Self::draw_with_caret`] with the pointer's hover over the field.
    pub fn draw_with_caret_hovered(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        caret: bool,
        hovered: bool,
    ) {
        self.draw_skinned_caret(batch, atlas, format, caret, None, hovered);
    }
    /// Draw with a custom nine-slice background and the field's own caret blink.
    pub fn draw_with_skin(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        skin: Option<&str>,
    ) {
        self.draw_with_skin_hovered(batch, atlas, format, skin, false);
    }
    /// [`Self::draw_with_skin`] with the pointer's hover over the field.
    pub fn draw_with_skin_hovered(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        skin: Option<&str>,
        hovered: bool,
    ) {
        let caret = self.cursor_visible();
        self.draw_skinned_caret(batch, atlas, format, caret, skin, hovered);
    }
    fn draw_skinned_caret(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        caret: bool,
        skin: Option<&str>,
        hovered: bool,
    ) {
        crate::widgets::text_cursor(hovered, self.editable);
        self.layout(atlas);
        // The focus outline and a press go round the box's frame where it has one.
        let rect = self
            .frame
            .unwrap_or([self.x, self.y, self.width, self.height]);
        crate::widgets::target_with_focus(rect, crate::widgets::Kind::Field, self.focused);
        crate::widgets::narratable(|| {
            let value = format.map_or_else(|| self.value.clone(), Text::plain);
            crate::widgets::Narratable::edit_box(self.message.clone(), value, rect)
                .focused(self.focused)
        });
        if self.bordered {
            let sprite = skin.unwrap_or(if self.focused {
                "gui/sprites/widget/text_field_highlighted"
            } else {
                "gui/sprites/widget/text_field"
            });
            nine_slice(
                batch,
                atlas,
                sprite,
                self.x,
                self.y,
                self.width,
                self.height,
                u32::MAX,
            );
        }
        let color = if self.editable {
            self.text_color
        } else {
            self.text_color_uneditable
        };
        let rest = &self.value[byte_index(&self.value, self.display)..];
        let shown_len = atlas.font.fit(rest, self.inner_width());
        let displayed = &rest[..byte_index(rest, shown_len)];
        let rel_cursor = self.cursor as isize - self.display as isize;
        let on_screen = rel_cursor >= 0 && rel_cursor as usize <= shown_len;
        let show_cursor = caret && on_screen;
        let styled = |from: usize, to: usize| -> Text {
            match format {
                Some(t) => t.slice(self.display + from, self.display + to),
                None => Text::literal(
                    &displayed[byte_index(displayed, from)..byte_index(displayed, to)],
                ),
            }
        };
        let start = if self.centered {
            self.text_start_x(atlas.font.width_text(&Text::literal(displayed)))
        } else {
            self.text_x()
        };
        let (tx, ty) = (start, self.text_y());
        let mut draw_x = tx;
        if !displayed.is_empty() {
            let half = if on_screen {
                rel_cursor as usize
            } else {
                shown_len
            };
            let t = styled(0, half);
            batch.text_styled(atlas, &t, draw_x, ty, color, true);
            draw_x += atlas.font.width_text(&t) + 1.0;
        }
        // EditBox.extractWidgetRenderState: `value.length() >= maxLength`
        // is Java's length, so the caret turns into a bar at the unit count.
        let insert =
            self.cursor < char_len(&self.value) || utf16_len(&self.value) >= self.max_length;
        let mut cursor_x = draw_x;
        if !on_screen {
            cursor_x = if rel_cursor > 0 { tx + self.width } else { tx };
        } else if insert {
            cursor_x -= 1.0;
            draw_x -= 1.0;
        }
        if !displayed.is_empty() && on_screen && (rel_cursor as usize) < shown_len {
            batch.text_styled(
                atlas,
                &styled(rel_cursor as usize, shown_len),
                draw_x,
                ty,
                color,
                true,
            );
        }
        if !insert && let Some(s) = &self.suggestion {
            batch.text(atlas, s, cursor_x - 1.0, ty, rgba(128, 128, 128, 255), true);
        }
        let rel_highlight =
            (self.highlight as isize - self.display as isize).clamp(0, shown_len as isize) as usize;
        if rel_highlight as isize != rel_cursor {
            let hx = tx
                + atlas
                    .font
                    .width(&displayed[..byte_index(displayed, rel_highlight)]);
            // textHighlight between the cursor and the anchor, clipped at the right edge.
            let right = self.x + self.width;
            let (x0, x1) = (cursor_x.min(right), (hx - 1.0).min(right));
            let (a, b) = (x0.min(x1), x0.max(x1));
            batch.text_highlight(
                atlas,
                (a, ty - 1.0, b - a, 11.0),
                self.invert_highlighted_text_color,
            );
        }
        if show_cursor {
            if insert {
                batch.fill(atlas, cursor_x, ty - 1.0, 1.0, 11.0, color);
            } else {
                batch.text(atlas, "_", cursor_x, ty, color, true);
            }
        }
        if self.focused {
            crate::preedit::report_caret(cursor_x, ty, 10.0);
        }
    }
    /// Character index under GUI x (mouse click).
    pub fn index_at(&self, atlas: &HudAtlas, x: f32) -> usize {
        let rest = &self.value[byte_index(&self.value, self.display)..];
        self.display + atlas.font.fit(rest, (x - self.text_x()).max(0.0))
    }
    /// GUI x of a character index (EditBox.getScreenX).
    pub fn screen_x(&self, atlas: &HudAtlas, index: usize) -> f32 {
        if index > char_len(&self.value) {
            return self.x;
        }
        let start = byte_index(&self.value, self.display);
        let end = byte_index(&self.value, index.max(self.display));
        self.text_x() + atlas.font.width(&self.value[start..end])
    }
}

#[cfg(test)]
mod tests;
