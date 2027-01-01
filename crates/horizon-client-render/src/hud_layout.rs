//! Layout of vanilla's `Hud` as draw calls (`GuiGraphicsExtractor` blits,
//! fills and text): the hotbar with its selection, off-hand slot, items and
//! attack indicator, the crosshair, armour, hearts, food, air bubbles, mount
//! hearts and the experience bar, plus the draw-call types and colour
//! helpers the other layouts share (`hud_overlays`, `chat`). Computed without
//! drawing so the parity fixture can compare them with the vanilla client.
use crate::{font::Font, text::Text};
use horizon_core::random::{LegacyRandom, RandomSource};
pub use mod_api::client::hud_layout::{
    Blend, ContextualBar, GuiVertex, HealthInputs, HeartKind, HudStatusFacts, HudStatusLayout,
    PoseOp,
};
use smallvec::{SmallVec, smallvec};
use std::borrow::Cow;

/// One `GuiGraphicsExtractor` call.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: a closed set the game matches without a wildcard
pub enum GuiDraw {
    /// `blitSprite(pipeline, sprite, x, y, w, h, color)`; `region` =
    /// (spriteW, spriteH, u, v) for the partial overload.
    Sprite {
        sprite: Cow<'static, str>,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        region: Option<[i32; 4]>,
        color: u32,
        blend: Blend,
    },
    /// `blitSprite(pipeline, TextureAtlasSprite, ...)` with a block atlas
    /// sprite (the nether portal overlay).
    AtlasSprite {
        sprite: Cow<'static, str>,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
    },
    /// `blit(pipeline, texture, x, y, u, v, w, h, srcW, srcH, texW, texH,
    /// color)`; `texture` is the path under `textures/` without `.png`.
    Blit {
        texture: Cow<'static, str>,
        blend: Blend,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        uv: [f32; 2],
        src: [i32; 2],
        tex: [i32; 2],
        color: u32,
    },
    /// `blit(RenderPipelines.GUI_TEXTURED, id, x, y, uv[0], uv[1], w, h, src[0], src[1], tex[0], tex[1], color)`
    /// for a standalone texture outside the GUI atlas (`assets/<namespace>/<path>`).
    Texture {
        id: mod_api::Identifier,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        uv: [f32; 2],
        src: [i32; 2],
        tex: [i32; 2],
        color: u32,
    },
    /// `fill(x0, y0, x1, y1, color)` with the corners sorted.
    Fill {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: u32,
    },
    /// `fillGradient(x0, y0, x1, y1, top, bottom)`: ARGB `top` along the `y0` edge
    /// blending to `bottom` along the `y1` edge, in the current pose and clip.
    /// Zero area or inversion on exactly one axis draws nothing. With both axes inverted,
    /// bounds are sorted and colours flipped: `top` stays on `y0`, now the lower edge.
    FillGradient {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        top: u32,
        bottom: u32,
    },
    /// `text(font, text, x, y, argb, dropShadow)`.
    Text {
        text: Text,
        x: i32,
        y: i32,
        color: u32,
        shadow: bool,
    },
    /// `item(owner, stack, x, y, seed)` for a hotbar slot (0-8, 40 = off hand)
    /// under the pose's x/y scale about (cx, cy) (the pop squeeze).
    Item {
        slot: u32,
        x: i32,
        y: i32,
        seed: i32,
        scale: [f32; 2],
        pivot: [f32; 2],
    },
    /// `pose().pushMatrix()` followed by `ops`.
    Push(Vec<PoseOp>),
    /// `pose().popMatrix()`.
    Pop,
    /// `PlayerFaceExtractor.extractRenderState`: a player's skin face by UUID,
    /// with optional hat layer, vertical flip, and ARGB tint.
    PlayerFace {
        uuid: u128,
        x: i32,
        y: i32,
        size: i32,
        hat: bool,
        flip: bool,
        color: u32,
    },
    /// Untextured triangles with a straight-alpha ARGB colour per corner, in the current pose
    /// and clip. Either winding draws. If any corner is non-finite (before or after the pose),
    /// nothing from this command is drawn.
    Triangles(Vec<[GuiVertex; 3]>),
}

/// A JOML `Matrix3x2f` as `[m00, m01, m10, m11, m20, m21]`.
pub type Pose = [f32; 6];
pub const IDENTITY: Pose = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Applies `op` like JOML's `translate` / `scale` / `rotate` (same float order).
pub fn pose_apply(m: &mut Pose, op: PoseOp) {
    match op {
        PoseOp::Translate(x, y) => {
            m[4] += m[0] * x + m[2] * y;
            m[5] += m[1] * x + m[3] * y;
        }
        PoseOp::Scale(x, y) => {
            m[0] *= x;
            m[1] *= x;
            m[2] *= y;
            m[3] *= y;
        }
        PoseOp::Rotate(angle) => {
            let (sin, cos) = angle.sin_cos();
            let (m00, m01, m10, m11) = (m[0], m[1], m[2], m[3]);
            m[0] = m00 * cos + m10 * sin;
            m[1] = m01 * cos + m11 * sin;
            m[2] = m10 * cos - m00 * sin;
            m[3] = m11 * cos - m01 * sin;
        }
    }
}

pub const WHITE: u32 = 0xFFFF_FFFF;

/// The highest top, in GUI px, of the draws that sit on the view (`None` for none): where a row
/// of the HUD begins.
pub fn draws_top(draws: &[GuiDraw]) -> Option<i32> {
    draws
        .iter()
        .filter_map(|d| match d {
            GuiDraw::Sprite { y, .. }
            | GuiDraw::AtlasSprite { y, .. }
            | GuiDraw::Blit { y, .. }
            | GuiDraw::Texture { y, .. }
            | GuiDraw::Text { y, .. }
            | GuiDraw::Item { y, .. }
            | GuiDraw::PlayerFace { y, .. } => Some(*y),
            GuiDraw::Fill { y0, .. } | GuiDraw::FillGradient { y0, .. } => Some(*y0),
            GuiDraw::Triangles(tris) => {
                let mut min_y: Option<f32> = None;
                for tri in tris {
                    for v in tri {
                        if !v.pos[0].is_finite() || !v.pos[1].is_finite() {
                            return None;
                        }
                        min_y = Some(match min_y {
                            Some(cur) => cur.min(v.pos[1]),
                            None => v.pos[1],
                        });
                    }
                }
                min_y.map(|y| y.floor() as i32)
            }
            GuiDraw::Push(_) | GuiDraw::Pop => None,
        })
        .min()
}

fn sprite(sprite: &'static str, x: i32, y: i32, w: i32, h: i32) -> GuiDraw {
    GuiDraw::Sprite {
        sprite: Cow::Borrowed(sprite),
        x,
        y,
        w,
        h,
        region: None,
        color: WHITE,
        blend: Blend::Textured,
    }
}
fn region(
    sprite: &'static str,
    size: [i32; 2],
    uv: [i32; 2],
    at: [i32; 2],
    w: i32,
    h: i32,
) -> GuiDraw {
    GuiDraw::Sprite {
        sprite: Cow::Borrowed(sprite),
        x: at[0],
        y: at[1],
        w,
        h,
        region: Some([size[0], size[1], uv[0], uv[1]]),
        color: WHITE,
        blend: Blend::Textured,
    }
}
/// A draw through `RenderPipelines.CROSSHAIR`.
fn crosshair_blend(mut d: GuiDraw) -> GuiDraw {
    if let GuiDraw::Sprite { blend, .. } = &mut d {
        *blend = Blend::Crosshair;
    }
    d
}
/// `graphics.fill`: the corners are sorted.
pub fn fill(x0: i32, y0: i32, x1: i32, y1: i32, color: u32) -> GuiDraw {
    GuiDraw::Fill {
        x0: x0.min(x1),
        y0: y0.min(y1),
        x1: x0.max(x1),
        y1: y0.max(y1),
        color,
    }
}
/// `graphics.text`: dropped when fully transparent.
fn text(out: &mut Vec<GuiDraw>, text: Text, x: i32, y: i32, color: u32, shadow: bool) {
    if color >> 24 != 0 {
        out.push(GuiDraw::Text {
            text,
            x,
            y,
            color,
            shadow,
        });
    }
}
/// `Options.getBackgroundColor(float)`: `chat_only` = `backgroundForChatOnly`.
pub fn background_color(chat_only: bool, opacity: f64, default: f32) -> u32 {
    let a = if chat_only { default } else { opacity as f32 };
    color_from_float(a, 0.0, 0.0, 0.0)
}

/// `Mth.floor`.
pub fn floor(x: f32) -> i32 {
    let i = x as i32;
    if x < i as f32 { i - 1 } else { i }
}
/// `Mth.ceil`.
pub fn ceil(x: f32) -> i32 {
    let i = x as i32;
    if x > i as f32 { i + 1 } else { i }
}
/// `ARGB.as8BitChannel`.
pub fn as8(v: f32) -> u32 {
    floor(v * 255.0) as u32
}
/// `ARGB.white(float)`.
pub fn white(alpha: f32) -> u32 {
    (as8(alpha) << 24) | 0xFF_FFFF
}
/// `ARGB.colorFromFloat`.
pub fn color_from_float(a: f32, r: f32, g: f32, b: f32) -> u32 {
    argb(as8(a), as8(r), as8(g), as8(b))
}
/// `ARGB.color(a, r, g, b)`.
pub fn argb(a: u32, r: u32, g: u32, b: u32) -> u32 {
    (a & 255) << 24 | (r & 255) << 16 | (g & 255) << 8 | (b & 255)
}
/// `ARGB.multiply`.
pub fn multiply(l: u32, r: u32) -> u32 {
    if l == WHITE {
        return r;
    }
    if r == WHITE {
        return l;
    }
    let c = |s: u32| ((l >> s) & 255) * ((r >> s) & 255) / 255;
    argb(c(24), c(16), c(8), c(0))
}
/// `Mth.lerpDiscrete`.
pub fn lerp_discrete(alpha: f32, p0: i32, p1: i32) -> i32 {
    p0 + floor(alpha * (p1 - p0 - 1) as f32) + i32::from(alpha > 0.0)
}
/// `Font.width` of styled text.
pub fn width(font: &Font, t: &Text) -> i32 {
    font.width_text(t) as i32
}

/// `Hud.extractItemHotbar` inputs.
pub struct HotbarInputs {
    pub selected: i32,
    /// The main arm is the right one (the off hand sits left of the hotbar).
    pub right_handed: bool,
    pub offhand: bool,
    /// Pop time minus partial tick (`ItemStack.getPopTime`) per hotbar slot
    /// that holds an item, then the off hand.
    pub slots: [Option<f32>; 9],
    pub offhand_pop: f32,
    /// Attack indicator progress in HOTBAR mode, usually `getAttackStrengthScale(0)`.
    pub attack: Option<f32>,
}

/// The origin of the stock item hotbar panel in absolute GUI pixels.
pub fn hotbar_origin(w: i32, h: i32) -> [i32; 2] {
    [w / 2 - 91, h - 22]
}

/// `Hud.extractItemHotbar`.
pub fn hotbar(w: i32, h: i32, i: &HotbarInputs) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    hotbar_into(w, h, i, &mut out);
    out
}

/// Appends [`hotbar`] draws to `out` without allocating a new buffer.
pub fn hotbar_into(w: i32, h: i32, i: &HotbarInputs, out: &mut Vec<GuiDraw>) {
    let center = w / 2;
    let [x, y] = hotbar_origin(w, h);
    out.push(sprite("hud/hotbar", x, y, 182, 22));
    out.push(sprite(
        "hud/hotbar_selection",
        x - 1 + i.selected * 20,
        y - 1,
        24,
        23,
    ));
    // The off hand is opposite the main arm.
    let offhand_left = i.right_handed;
    if i.offhand {
        if offhand_left {
            out.push(sprite(
                "hud/hotbar_offhand_left",
                center - 91 - 29,
                h - 23,
                29,
                24,
            ));
        } else {
            out.push(sprite(
                "hud/hotbar_offhand_right",
                center + 91,
                h - 23,
                29,
                24,
            ));
        }
    }
    let slot = |slot: u32, x: i32, y: i32, seed: i32, pop: f32, out: &mut Vec<GuiDraw>| {
        let (scale, pivot) = if pop > 0.0 {
            let squeeze = 1.0 + pop / 5.0;
            (
                [1.0 / squeeze, (squeeze + 1.0) / 2.0],
                [(x + 8) as f32, (y + 12) as f32],
            )
        } else {
            ([1.0, 1.0], [0.0, 0.0])
        };
        out.push(GuiDraw::Item {
            slot,
            x,
            y,
            seed,
            scale,
            pivot,
        });
    };
    let mut seed = 1;
    for (n, pop) in i.slots.iter().enumerate() {
        if let Some(pop) = pop {
            slot(n as u32, x + 3 + n as i32 * 20, y + 3, seed, *pop, out);
        }
        seed += 1;
    }
    if i.offhand {
        let x = if offhand_left {
            center - 91 - 26
        } else {
            center + 91 + 10
        };
        slot(40, x, h - 16 - 3, seed, i.offhand_pop, out);
    }
    if let Some(scale) = i.attack
        && scale < 1.0
    {
        let y = h - 20;
        let x = if offhand_left {
            center + 91 + 6
        } else {
            center - 91 - 22
        };
        let progress = (scale * 19.0) as i32;
        out.push(sprite(
            "hud/hotbar_attack_indicator_background",
            x,
            y,
            18,
            18,
        ));
        out.push(region(
            "hud/hotbar_attack_indicator_progress",
            [18, 18],
            [0, 18 - progress],
            [x, y + 18 - progress],
            18,
            progress,
        ));
    }
}

/// `Hud.extractCrosshair`'s full attack indicator: at full strength on a
/// living, alive `crosshairPickEntity` (`target`) with a weapon slower than
/// `MIN_CROSSHAIR_ATTACK_SPEED` (`delay` is
/// `getCurrentItemAttackStrengthDelay`).
pub fn full_attack_indicator(scale: f32, delay: f32, target: Option<bool>) -> bool {
    scale >= 1.0 && delay > 5.0 && target == Some(true)
}

/// `Hud.extractCrosshair` (first person, not hidden for spectators), every
/// sprite through the inverting `CROSSHAIR` pipeline: `attack` is
/// `getAttackStrengthScale(0)` in CROSSHAIR indicator mode and `full`
/// whether the full indicator shows ([`full_attack_indicator`]).
pub fn crosshair(w: i32, h: i32, attack: Option<f32>, full: bool) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    crosshair_into(w, h, attack, full, &mut out);
    out
}

/// Appends [`crosshair`] draws to `out` without allocating a new buffer.
pub fn crosshair_into(w: i32, h: i32, attack: Option<f32>, full: bool, out: &mut Vec<GuiDraw>) {
    out.push(crosshair_blend(sprite(
        "hud/crosshair",
        (w - 15) / 2,
        (h - 15) / 2,
        15,
        15,
    )));
    if let Some(scale) = attack {
        let (x, y) = (w / 2 - 8, h / 2 - 7 + 16);
        if full {
            out.push(crosshair_blend(sprite(
                "hud/crosshair_attack_indicator_full",
                x,
                y,
                16,
                16,
            )));
        } else if scale < 1.0 {
            let progress = (scale * 17.0) as i32;
            out.push(crosshair_blend(sprite(
                "hud/crosshair_attack_indicator_background",
                x,
                y,
                16,
                4,
            )));
            out.push(crosshair_blend(region(
                "hud/crosshair_attack_indicator_progress",
                [16, 4],
                [0, 0],
                [x, y],
                progress,
                4,
            )));
        }
    }
}

/// `ExperienceBar.extractBackground` and `ContextualBar.extractExperienceLevel`;
/// `width` measures text with the font.
pub fn experience(
    w: i32,
    h: i32,
    progress: f32,
    level: i32,
    bar: bool,
    width: &dyn Fn(&str) -> i32,
) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    experience_into(w, h, progress, level, bar, width, &mut out);
    out
}

/// Appends [`experience`] draws to `out` without allocating a new buffer.
pub fn experience_into(
    w: i32,
    h: i32,
    progress: f32,
    level: i32,
    bar: bool,
    width: &dyn Fn(&str) -> i32,
    out: &mut Vec<GuiDraw>,
) {
    experience_colored_into([None; 2], w, h, progress, level, bar, width, out);
}

/// [`experience`] with a resource pack's level number colours (Polytone `text.xpbar`: the
/// number's, then its outline's; `None` keeps vanilla's).
pub fn experience_colored(
    [number, outline]: [Option<u32>; 2],
    w: i32,
    h: i32,
    progress: f32,
    level: i32,
    bar: bool,
    width: &dyn Fn(&str) -> i32,
) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    experience_colored_into(
        [number, outline],
        w,
        h,
        progress,
        level,
        bar,
        width,
        &mut out,
    );
    out
}

/// Appends [`experience_colored`] draws to `out` without allocating a new buffer.
/// The level number is included whenever `level` is positive.
pub fn experience_colored_into(
    [number, outline]: [Option<u32>; 2],
    w: i32,
    h: i32,
    progress: f32,
    level: i32,
    bar: bool,
    width: &dyn Fn(&str) -> i32,
    out: &mut Vec<GuiDraw>,
) {
    experience_colored_into_with_level(
        [number, outline],
        w,
        h,
        progress,
        level,
        bar,
        true,
        width,
        out,
    );
}

/// [`experience_colored_into`] with an independent gate for the numeric level.
pub fn experience_colored_into_with_level(
    [number, outline]: [Option<u32>; 2],
    w: i32,
    h: i32,
    progress: f32,
    level: i32,
    bar: bool,
    show_level: bool,
    width: &dyn Fn(&str) -> i32,
    out: &mut Vec<GuiDraw>,
) {
    if bar {
        let (left, top) = (w / 2 - 91, h - 32 + 3);
        let filled = (progress * 183.0) as i32;
        out.push(sprite("hud/experience_bar_background", left, top, 182, 5));
        if filled > 0 {
            out.push(region(
                "hud/experience_bar_progress",
                [182, 5],
                [0, 0],
                [left, top],
                filled,
                5,
            ));
        }
    }
    if show_level && level > 0 {
        let text = level.to_string();
        let x = (w - width(&text)) / 2;
        let y = h - 24 - 9 - 2;
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            self::text(
                out,
                Text::literal(&text),
                x + dx,
                y + dy,
                outline.map_or(0xFF00_0000, opaque),
                false,
            );
        }
        let color = number.map_or(0xFF80_FF20, opaque);
        self::text(out, Text::literal(text), x, y, color, false);
    }
}

/// State kept between frames (`Hud.lastHealth`, `displayHealth`, ...).
#[derive(Clone, Debug, Default)]
pub struct HealthHud {
    pub last_health: i32,
    pub display_health: i32,
    /// `Util.getMillis()` of the last health change.
    pub last_health_time: i64,
    pub health_blink_time: i64,
    /// `Hud.lastBubblePopSoundPlayed`.
    pub last_bubble_pop_sound: i32,
    /// The `ui.hud.bubble_pop` volume and pitch `playAirBubblePoppedSound`
    /// asked for this frame; the caller plays it and clears it.
    pub bubble_pop_sound: Option<(f32, f32)>,
}

/// `Hud.getVehicleMaxHearts` for a vehicle that shows its health.
pub fn vehicle_max_hearts(max_health: f32) -> i32 {
    (((max_health + 0.5) as i32) / 2).min(30)
}

/// `Hud.extractVehicleHealth`.
pub fn vehicle_health(w: i32, h: i32, hearts: i32, health: f32) -> Vec<GuiDraw> {
    vehicle_health_with_offset(w, h, hearts, health, 0)
}

/// [`vehicle_health`] with a pixel offset applied to every vehicle-health row.
pub fn vehicle_health_with_offset(
    w: i32,
    h: i32,
    hearts: i32,
    health: f32,
    offset: i32,
) -> Vec<GuiDraw> {
    let mut out = Vec::new();
    vehicle_health_into_with_offset(w, h, hearts, health, offset, &mut out);
    out
}

/// Appends [`vehicle_health`] draws to `out` without allocating a new buffer.
pub fn vehicle_health_into(w: i32, h: i32, hearts: i32, health: f32, out: &mut Vec<GuiDraw>) {
    vehicle_health_into_with_offset(w, h, hearts, health, 0, out);
}

/// [`vehicle_health_into`] with a pixel offset applied to every vehicle-health row.
pub fn vehicle_health_into_with_offset(
    w: i32,
    h: i32,
    hearts: i32,
    health: f32,
    offset: i32,
    out: &mut Vec<GuiDraw>,
) {
    let current = f64::from(health).ceil() as i32;
    let x_right = w / 2 + 91;
    let mut yo = h.saturating_sub(39).saturating_add(offset);
    let mut hearts = hearts;
    let mut base = 0;
    while hearts > 0 {
        let row = hearts.min(10);
        hearts -= row;
        for i in 0..row {
            let xo = x_right - i * 8 - 9;
            out.push(sprite("hud/heart/vehicle_container", xo, yo, 9, 9));
            if i * 2 + 1 + base < current {
                out.push(sprite("hud/heart/vehicle_full", xo, yo, 9, 9));
            }
            if i * 2 + 1 + base == current {
                out.push(sprite("hud/heart/vehicle_half", xo, yo, 9, 9));
            }
        }
        yo -= 10;
        base += 20;
    }
}

fn heart(
    kind: Option<HeartKind>,
    absorbing: bool,
    hardcore: bool,
    half: bool,
    blink: bool,
) -> &'static str {
    // Hud.HeartType sprites: [full, full_blinking, half, half_blinking] x [normal, hardcore].
    let table: [&'static str; 8] = match (kind, absorbing) {
        (None, _) => [
            "hud/heart/container",
            "hud/heart/container_blinking",
            "hud/heart/container",
            "hud/heart/container_blinking",
            "hud/heart/container_hardcore",
            "hud/heart/container_hardcore_blinking",
            "hud/heart/container_hardcore",
            "hud/heart/container_hardcore_blinking",
        ],
        (_, true) => [
            "hud/heart/absorbing_full",
            "hud/heart/absorbing_full_blinking",
            "hud/heart/absorbing_half",
            "hud/heart/absorbing_half_blinking",
            "hud/heart/absorbing_hardcore_full",
            "hud/heart/absorbing_hardcore_full_blinking",
            "hud/heart/absorbing_hardcore_half",
            "hud/heart/absorbing_hardcore_half_blinking",
        ],
        (Some(HeartKind::Normal), _) => [
            "hud/heart/full",
            "hud/heart/full_blinking",
            "hud/heart/half",
            "hud/heart/half_blinking",
            "hud/heart/hardcore_full",
            "hud/heart/hardcore_full_blinking",
            "hud/heart/hardcore_half",
            "hud/heart/hardcore_half_blinking",
        ],
        (Some(HeartKind::Poisoned), _) => [
            "hud/heart/poisoned_full",
            "hud/heart/poisoned_full_blinking",
            "hud/heart/poisoned_half",
            "hud/heart/poisoned_half_blinking",
            "hud/heart/poisoned_hardcore_full",
            "hud/heart/poisoned_hardcore_full_blinking",
            "hud/heart/poisoned_hardcore_half",
            "hud/heart/poisoned_hardcore_half_blinking",
        ],
        (Some(HeartKind::Withered), _) => [
            "hud/heart/withered_full",
            "hud/heart/withered_full_blinking",
            "hud/heart/withered_half",
            "hud/heart/withered_half_blinking",
            "hud/heart/withered_hardcore_full",
            "hud/heart/withered_hardcore_full_blinking",
            "hud/heart/withered_hardcore_half",
            "hud/heart/withered_hardcore_half_blinking",
        ],
        (Some(HeartKind::Frozen), _) => [
            "hud/heart/frozen_full",
            "hud/heart/frozen_full_blinking",
            "hud/heart/frozen_half",
            "hud/heart/frozen_half_blinking",
            "hud/heart/frozen_hardcore_full",
            "hud/heart/frozen_hardcore_full_blinking",
            "hud/heart/frozen_hardcore_half",
            "hud/heart/frozen_hardcore_half_blinking",
        ],
    };
    table[usize::from(hardcore) * 4 + usize::from(half) * 2 + usize::from(blink)]
}

impl HealthHud {
    /// The blink `Hud.extractPlayerHealth` computes before updating health history for this frame.
    pub fn heart_blink(&self, tick: i32) -> bool {
        let tick = i64::from(tick);
        self.health_blink_time > tick && (self.health_blink_time - tick) / 3 % 2 == 1
    }

    /// `Hud.extractPlayerHealth` for a screen of `w` x `h` GUI pixels.
    pub fn layout(&mut self, i: &HealthInputs, w: i32, h: i32) -> Vec<GuiDraw> {
        self.layout_with_heart_blink(i, w, h, self.heart_blink(i.tick))
    }

    /// The vanilla layout with an explicit blink argument for `Hud.extractHearts`.
    pub fn layout_with_heart_blink(
        &mut self,
        i: &HealthInputs,
        w: i32,
        h: i32,
        blink: bool,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        self.layout_into_with_heart_blink(i, w, h, blink, &mut out);
        out
    }

    /// Appends [`HealthHud::layout`] draws to `out` without allocating a new buffer.
    pub fn layout_into(&mut self, i: &HealthInputs, w: i32, h: i32, out: &mut Vec<GuiDraw>) {
        self.layout_into_with_heart_blink(i, w, h, self.heart_blink(i.tick), out);
    }

    /// [`HealthHud::layout_into`] with an explicit blink argument for `Hud.extractHearts`.
    pub fn layout_into_with_heart_blink(
        &mut self,
        i: &HealthInputs,
        w: i32,
        h: i32,
        blink: bool,
        out: &mut Vec<GuiDraw>,
    ) {
        let layout = HudStatusLayout {
            vehicle_health_offset: 0,
            show_food_while_riding: false,
            air_vehicle_health_hearts: i.vehicle_hearts,
            contextual_bar: ContextualBar::Empty,
            show_experience_level: true,
        };
        self.layout_into_with_heart_blink_and_status(i, w, h, blink, &layout, out);
    }

    /// Appends the player status rows with the supplied shared HUD layout decisions.
    pub fn layout_into_with_heart_blink_and_status(
        &mut self,
        i: &HealthInputs,
        w: i32,
        h: i32,
        blink: bool,
        layout: &HudStatusLayout,
        out: &mut Vec<GuiDraw>,
    ) {
        self.tick_health(i);
        self.extract_into_with_status(i, w, h, blink, layout, out);
    }

    /// `Hud.tickPlayerHealth`: the display-health and blink bookkeeping
    /// `layout_into_with_heart_blink` runs before extracting.
    fn tick_health(&mut self, i: &HealthInputs) {
        let tick = i64::from(i.tick);
        let current = ceil(i.health);
        if current < self.last_health && i.damage_cooldown {
            self.last_health_time = i.millis;
            self.health_blink_time = tick + 20;
        } else if current > self.last_health && i.damage_cooldown {
            self.last_health_time = i.millis;
            self.health_blink_time = tick + 10;
        }
        if i.millis - self.last_health_time > 1000 {
            self.display_health = current;
            self.last_health_time = i.millis;
        }
        self.last_health = current;
    }

    /// `Hud.extractPlayerHealth` on the state as it stands (no tick):
    /// 26.4 folds `displayHealth` into the max health, so a caller that
    /// presets the tick state extracts with exactly that state.
    pub fn extract_into_with_heart_blink(
        &mut self,
        i: &HealthInputs,
        w: i32,
        h: i32,
        blink: bool,
        out: &mut Vec<GuiDraw>,
    ) {
        let layout = HudStatusLayout {
            vehicle_health_offset: 0,
            show_food_while_riding: false,
            air_vehicle_health_hearts: i.vehicle_hearts,
            contextual_bar: ContextualBar::Empty,
            show_experience_level: true,
        };
        self.extract_into_with_status(i, w, h, blink, &layout, out);
    }

    fn extract_into_with_status(
        &mut self,
        i: &HealthInputs,
        w: i32,
        h: i32,
        blink: bool,
        layout: &HudStatusLayout,
        out: &mut Vec<GuiDraw>,
    ) {
        let current = ceil(i.health);
        let old = self.display_health;
        let mut random = LegacyRandom::new(i64::from(i.tick.wrapping_mul(312_871)));
        let mut next = |bound: i32| random.next_int_bound(bound).unwrap_or(0);
        let (x_left, x_right, y_base) = (w / 2 - 91, w / 2 + 91, h - 39);
        let max_health = i.max_health.max(old.max(current) as f32);
        let absorption = ceil(i.absorption);
        let rows = ceil((max_health + absorption as f32) / 2.0 / 10.0);
        let row_height = (10 - (rows - 2)).max(3);
        let mut y_air = y_base - 10;
        let offset_index = if i.regeneration {
            i.tick % ceil(max_health + 5.0)
        } else {
            -1
        };
        if i.armor > 0 {
            let y = y_base - (rows - 1) * row_height - 10;
            for n in 0..10 {
                let x = x_left + n * 8;
                if n * 2 + 1 < i.armor {
                    out.push(sprite("hud/armor_full", x, y, 9, 9));
                }
                if n * 2 + 1 == i.armor {
                    out.push(sprite("hud/armor_half", x, y, 9, 9));
                }
                if n * 2 + 1 > i.armor {
                    out.push(sprite("hud/armor_empty", x, y, 9, 9));
                }
            }
        }
        let containers = f64::from(max_health / 2.0).ceil() as i32;
        let absorb_containers = (f64::from(absorption) / 2.0).ceil() as i32;
        for c in (0..containers + absorb_containers).rev() {
            let (row, column) = (c / 10, c % 10);
            let x = x_left + column * 8;
            let mut y = y_base - row * row_height;
            if current + absorption <= 4 {
                y += next(2);
            }
            if c < containers && c == offset_index {
                y -= 2;
            }
            out.push(sprite(
                heart(None, false, i.hardcore, false, blink),
                x,
                y,
                9,
                9,
            ));
            let halves = c * 2;
            if c >= containers {
                let ah = halves - containers * 2;
                if ah < absorption {
                    let withered = i.kind == HeartKind::Withered;
                    let name = heart(
                        Some(i.kind),
                        !withered,
                        i.hardcore,
                        ah + 1 == absorption,
                        false,
                    );
                    out.push(sprite(name, x, y, 9, 9));
                }
            }
            if blink && halves < old {
                let name = heart(Some(i.kind), false, i.hardcore, halves + 1 == old, true);
                out.push(sprite(name, x, y, 9, 9));
            }
            if halves < current {
                let name = heart(
                    Some(i.kind),
                    false,
                    i.hardcore,
                    halves + 1 == current,
                    false,
                );
                out.push(sprite(name, x, y, 9, 9));
            }
        }
        let show_food = i.vehicle_hearts == 0 || layout.show_food_while_riding;
        if show_food {
            let (empty, half, full) = if i.hunger {
                (
                    "hud/food_empty_hunger",
                    "hud/food_half_hunger",
                    "hud/food_full_hunger",
                )
            } else {
                ("hud/food_empty", "hud/food_half", "hud/food_full")
            };
            for n in 0..10 {
                let mut y = y_base;
                if i.saturation <= 0.0 && i.tick % (i.food * 3 + 1) == 0 {
                    y += next(3) - 1;
                }
                let x = x_right - n * 8 - 9;
                out.push(sprite(empty, x, y, 9, 9));
                if n * 2 + 1 < i.food {
                    out.push(sprite(full, x, y, 9, 9));
                }
                if n * 2 + 1 == i.food {
                    out.push(sprite(half, x, y, 9, 9));
                }
            }
            y_air -= 10;
        }
        // Hud.extractAirBubbles.
        let max_air = i.max_air.max(1);
        let air = i.air.clamp(0, max_air);
        if i.under_water || air < max_air {
            let rows = (f64::from(layout.air_vehicle_health_hearts.max(0)) / 10.0).ceil() as i32;
            let y = y_air.saturating_sub((rows - 1).saturating_mul(10));
            let bubble = |offset: i32| ceil(((air + offset) * 10) as f32 / max_air as f32);
            let full = bubble(-2);
            let popping = bubble(0);
            let delay = i32::from(air != 0 && i.under_water);
            let empty = 10 - bubble(delay);
            if !i.under_water {
                self.last_bubble_pop_sound = 0;
            }
            for b in 1..=10 {
                let x = x_right - (b - 1) * 8 - 9;
                if b <= full {
                    out.push(sprite("hud/air", x, y, 9, 9));
                } else if full != popping && b == popping && i.under_water {
                    out.push(sprite("hud/air_bursting", x, y, 9, 9));
                    // Hud.playAirBubblePoppedSound.
                    if self.last_bubble_pop_sound != b {
                        let volume = 0.5 + 0.1 * (empty - 3 + 1).max(0) as f32;
                        let pitch = 1.0 + 0.1 * (empty - 5 + 1).max(0) as f32;
                        self.bubble_pop_sound = Some((volume, pitch));
                        self.last_bubble_pop_sound = b;
                    }
                } else if b > 10 - empty {
                    let wobble = if empty == 10 && i.tick % 2 == 0 {
                        next(2)
                    } else {
                        0
                    };
                    out.push(sprite("hud/air_empty", x, y + wobble, 9, 9));
                }
            }
        }
    }
}

/// Draws the calls with the HUD batch under their poses; items are left to
/// the caller (they need the item renderer) and so are the vignette and
/// nausea blits (their blending needs the screen-effect pipeline).
pub fn paint(batch: &mut crate::hud::HudBatch, atlas: &crate::hud::HudAtlas, draws: &[GuiDraw]) {
    paint_translated(batch, atlas, draws, [0.0; 2]);
}

/// [`paint`], reusing `scratch` for staged glyphs across any [`GuiDraw::Text`] calls.
pub fn paint_with_scratch(
    batch: &mut crate::hud::HudBatch,
    atlas: &crate::hud::HudAtlas,
    draws: &[GuiDraw],
    scratch: &mut crate::hud::HudGlyphScratch,
) {
    paint_translated_with_scratch(batch, atlas, draws, [0.0; 2], scratch, None);
}

/// Skin texture lookup for [`GuiDraw::PlayerFace`] calls.
pub trait GuiFaces {
    /// Atlas sprite key for `uuid`'s skin (downloaded skin once resident, else default skin).
    fn face_skin(&mut self, uuid: u128) -> String;
}

/// Paints the same calls starting at `translation` instead of the origin.
pub fn paint_translated(
    batch: &mut crate::hud::HudBatch,
    atlas: &crate::hud::HudAtlas,
    draws: &[GuiDraw],
    translation: [f32; 2],
) {
    if draws.is_empty() {
        return;
    }
    let mut scratch = crate::hud::HudGlyphScratch::new();
    paint_translated_with_scratch(batch, atlas, draws, translation, &mut scratch, None);
}

/// Paints the same calls starting at `translation`, resolving [`GuiDraw::PlayerFace`] through
/// `faces`.
pub fn paint_translated_with_faces(
    batch: &mut crate::hud::HudBatch,
    atlas: &crate::hud::HudAtlas,
    draws: &[GuiDraw],
    translation: [f32; 2],
    faces: &mut dyn GuiFaces,
) {
    if draws.is_empty() {
        return;
    }
    let mut scratch = crate::hud::HudGlyphScratch::new();
    paint_translated_with_scratch(batch, atlas, draws, translation, &mut scratch, Some(faces));
}

fn blit_textured(
    batch: &mut crate::hud::HudBatch,
    atlas: &crate::hud::HudAtlas,
    texture: &str,
    rect: [i32; 4],
    uv: [f32; 2],
    src: [i32; 2],
    tex: [i32; 2],
    color: u32,
) {
    let Some(mut r) = atlas.sprites.get(texture).copied() else {
        return;
    };
    let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
    let u0 = r.u0 + du * uv[0] / tex[0] as f32;
    let v0 = r.v0 + dv * uv[1] / tex[1] as f32;
    r.u1 = r.u0 + du * (uv[0] + src[0] as f32) / tex[0] as f32;
    r.v1 = r.v0 + dv * (uv[1] + src[1] as f32) / tex[1] as f32;
    r.u0 = u0;
    r.v0 = v0;
    batch.rect_uv(
        rect[0] as f32,
        rect[1] as f32,
        rect[2] as f32,
        rect[3] as f32,
        r,
        abgr(color),
    );
}

/// [`paint_translated`], reusing `scratch` for staged glyphs.
pub(crate) fn paint_translated_with_scratch(
    batch: &mut crate::hud::HudBatch,
    atlas: &crate::hud::HudAtlas,
    draws: &[GuiDraw],
    [dx, dy]: [f32; 2],
    scratch: &mut crate::hud::HudGlyphScratch,
    mut faces: Option<&mut dyn GuiFaces>,
) {
    if draws.is_empty() {
        return;
    }
    const GUI_SPRITE_PREFIX: &str = "gui/sprites/";
    let mut stack: SmallVec<[Pose; 4]> = smallvec![[1.0, 0.0, 0.0, 1.0, dx, dy]];
    // Stack buffer for typical `gui/sprites/<name>` keys; spills only on >116-byte sprite names.
    let mut name_buf = [0u8; 128];
    name_buf[..GUI_SPRITE_PREFIX.len()].copy_from_slice(GUI_SPRITE_PREFIX.as_bytes());
    let mut name_overflow = String::new();
    for d in draws {
        let start = batch.vertices.len();
        let pose = *stack.last().unwrap_or(&IDENTITY);
        match d {
            GuiDraw::Sprite {
                sprite,
                x,
                y,
                w,
                h,
                region,
                color,
                blend,
            } => {
                // Effect sprites belong to the mob_effect atlas directory (a
                // content mod's under its namespace); the other blitSprite
                // ids refer to GUI sprites.
                let sprite: &str = sprite;
                let effect = sprite.starts_with("mob_effect/")
                    || sprite
                        .split_once(':')
                        .is_some_and(|(_, path)| path.starts_with("mob_effect/"));
                let key: &str = if effect {
                    sprite
                } else {
                    let (ns, path) = match sprite.split_once(':') {
                        Some(("minecraft", path)) => ("", path),
                        Some((ns, path)) => (ns, path),
                        None => ("", sprite),
                    };
                    let ns_len = if ns.is_empty() { 0 } else { ns.len() + 1 };
                    let end = ns_len + GUI_SPRITE_PREFIX.len() + path.len();
                    if end <= name_buf.len() {
                        let mut pos = 0;
                        if !ns.is_empty() {
                            name_buf[..ns.len()].copy_from_slice(ns.as_bytes());
                            pos += ns.len();
                            name_buf[pos] = b':';
                            pos += 1;
                        }
                        name_buf[pos..pos + GUI_SPRITE_PREFIX.len()]
                            .copy_from_slice(GUI_SPRITE_PREFIX.as_bytes());
                        pos += GUI_SPRITE_PREFIX.len();
                        name_buf[pos..pos + path.len()].copy_from_slice(path.as_bytes());
                        std::str::from_utf8(&name_buf[..end]).expect("valid utf-8 sprite key")
                    } else {
                        name_overflow.clear();
                        if !ns.is_empty() {
                            name_overflow.push_str(ns);
                            name_overflow.push(':');
                        }
                        name_overflow.push_str(GUI_SPRITE_PREFIX);
                        name_overflow.push_str(path);
                        name_overflow.as_str()
                    }
                };
                let found = match effect {
                    true => atlas.sprite_or_missing(key),
                    false => atlas.gui_sprite_or_packed(sprite, key),
                };
                let Some(r) = found else {
                    continue;
                };
                let at = [*x as f32, *y as f32, *w as f32, *h as f32];
                let quad = if *blend == Blend::Textured {
                    crate::hud::GuiQuad::sprite(atlas, sprite, r)
                } else {
                    crate::hud::GuiQuad::native(r)
                };
                let cropped = match *region {
                    Some([sw, sh, u, v]) => {
                        quad.crop([sw as f32, sh as f32], [u as f32, v as f32, at[2], at[3]])
                    }
                    None => quad,
                };
                match crate::hud::sprite_modifiers::draws(
                    atlas,
                    key,
                    cropped.native,
                    at,
                    abgr(*color),
                ) {
                    // A Polytone screen sprite modifier: the sprite changed, then its overlays.
                    Some(draws) => {
                        for d in draws {
                            // Polytone supplies its own atlas rectangles, which aren't necessarily
                            // the original GUI sprite's crop.
                            crate::hud::GuiQuad::native(d.rect).draw(batch, d.at, d.color);
                        }
                    }
                    None => cropped.draw(batch, at, abgr(*color)),
                }
                match blend {
                    Blend::Textured => {}
                    Blend::Vignette => batch.blend_since(start, crate::hud::Blend::SpriteVignette),
                    Blend::Nausea => batch.blend_since(start, crate::hud::Blend::Additive),
                    Blend::Crosshair => batch.invert_since(start),
                }
            }
            GuiDraw::AtlasSprite {
                sprite,
                x,
                y,
                w,
                h,
                color,
            } => {
                // A sprite the atlas lacks (a pack's portal particle
                // texture that does not exist) draws as the missing
                // sprite, as a stitched atlas answers, not nothing.
                if let Some(r) = atlas.sprite_or_missing(sprite) {
                    batch.rect_uv(*x as f32, *y as f32, *w as f32, *h as f32, r, abgr(*color));
                }
            }
            GuiDraw::Blit {
                texture,
                blend: Blend::Textured,
                x,
                y,
                w,
                h,
                uv,
                src,
                tex,
                color,
            } => {
                blit_textured(
                    batch,
                    atlas,
                    texture.as_ref(),
                    [*x, *y, *w, *h],
                    *uv,
                    *src,
                    *tex,
                    *color,
                );
            }
            GuiDraw::Blit { .. } | GuiDraw::Item { .. } => {}
            GuiDraw::Texture {
                id,
                x,
                y,
                w,
                h,
                uv,
                src,
                tex,
                color,
            } => {
                batch.standalone_texture(
                    atlas,
                    id,
                    [*x as f32, *y as f32, *w as f32, *h as f32],
                    *uv,
                    [src[0] as f32, src[1] as f32],
                    [tex[0] as f32, tex[1] as f32],
                    abgr(*color),
                );
            }
            GuiDraw::Fill {
                x0,
                y0,
                x1,
                y1,
                color,
            } => {
                batch.fill(
                    atlas,
                    *x0 as f32,
                    *y0 as f32,
                    (x1 - x0) as f32,
                    (y1 - y0) as f32,
                    abgr(*color),
                );
            }
            GuiDraw::FillGradient {
                x0,
                y0,
                x1,
                y1,
                top,
                bottom,
            } => {
                if x1 != x0 && y1 != y0 && (x1 > x0) == (y1 > y0) {
                    let (x, y) = ((*x0).min(*x1) as f32, (*y0).min(*y1) as f32);
                    let rect = (x, y, (*x0).max(*x1) as f32 - x, (*y0).max(*y1) as f32 - y);
                    let (top, bottom) = if y1 > y0 {
                        (*top, *bottom)
                    } else {
                        (*bottom, *top)
                    };
                    batch.fill_gradient(atlas, rect, abgr(top), abgr(bottom));
                }
            }
            GuiDraw::Text {
                text,
                x,
                y,
                color,
                shadow,
            } => {
                batch.text_styled_with_scratch(
                    atlas,
                    text,
                    *x as f32,
                    *y as f32,
                    abgr(*color),
                    *shadow,
                    scratch,
                );
            }
            GuiDraw::Push(ops) => {
                let mut m = pose;
                for op in ops {
                    pose_apply(&mut m, *op);
                }
                stack.push(m);
            }
            GuiDraw::Pop => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            GuiDraw::PlayerFace {
                uuid,
                x,
                y,
                size,
                hat,
                flip,
                color,
            } => {
                let Some(faces) = faces.as_deref_mut() else {
                    continue;
                };
                let skin = faces.face_skin(*uuid);
                let mut blits = Vec::with_capacity(if *hat { 2 } else { 1 });
                crate::tab_list::face(&mut blits, &skin, *x, *y, *size, *hat, *flip, *color);
                for blit in blits {
                    if let GuiDraw::Blit {
                        texture,
                        x,
                        y,
                        w,
                        h,
                        uv,
                        src,
                        tex,
                        color,
                        ..
                    } = blit
                    {
                        blit_textured(
                            batch,
                            atlas,
                            texture.as_ref(),
                            [x, y, w, h],
                            uv,
                            src,
                            tex,
                            color,
                        );
                    }
                }
            }
            GuiDraw::Triangles(tris) => {
                let all_finite = tris.iter().all(|tri| {
                    tri.iter().all(|v| {
                        let [x, y] = v.pos;
                        if !x.is_finite() || !y.is_finite() {
                            return false;
                        }
                        if pose != IDENTITY {
                            let px = pose[0] * x + pose[2] * y + pose[4];
                            let py = pose[1] * x + pose[3] * y + pose[5];
                            px.is_finite() && py.is_finite()
                        } else {
                            true
                        }
                    })
                });
                if all_finite {
                    for tri in tris {
                        let corners = [tri[0].pos, tri[1].pos, tri[2].pos];
                        let colors = [abgr(tri[0].argb), abgr(tri[1].argb), abgr(tri[2].argb)];
                        batch.fill_triangle_shaded(atlas, corners, colors);
                    }
                }
            }
        }
        if pose != IDENTITY {
            for v in &mut batch.vertices[start..] {
                let [x, y] = v.pos;
                v.pos = [
                    pose[0] * x + pose[2] * y + pose[4],
                    pose[1] * x + pose[3] * y + pose[5],
                ];
            }
        }
    }
}

/// An ARGB colour as the HUD batch's packed RGBA.
pub fn abgr(color: u32) -> u32 {
    let [a, r, g, b] = color.to_be_bytes();
    crate::hud::rgba(r, g, b, a)
}

/// A pack colour without an alpha drawn opaque, as `ARGB.opaque` makes it (one with alpha keeps it).
fn opaque(color: u32) -> u32 {
    if color >> 24 == 0 {
        color | 0xFF00_0000
    } else {
        color
    }
}

#[cfg(test)]
#[path = "hud_layout_gradient_tests.rs"]
mod gradient_tests;

#[cfg(test)]
#[path = "hud_layout_face_tests.rs"]
mod face_tests;

#[cfg(test)]
#[path = "hud_layout_triangle_tests.rs"]
mod triangle_tests;

#[cfg(test)]
mod pose_tests;

#[cfg(test)]
mod heart_blink_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "hud_layout_blend_tests.rs"]
mod blend_tests;
