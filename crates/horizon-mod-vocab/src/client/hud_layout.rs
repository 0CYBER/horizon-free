//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
use std::borrow::Cow;
/// A `Matrix3x2fStack` operation applied to a copy of the current pose.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum PoseOp {
    Translate(f32, f32),
    Scale(f32, f32),
    /// `Matrix3x2fStack.rotate(angle)`: radians, a positive angle turning +x toward +y
    /// (clockwise on the screen, whose y grows downward).
    Rotate(f32),
}
/// The render pipeline of a texture blit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum Blend {
    /// `GUI_TEXTURED`.
    Textured,
    /// `VIGNETTE`: `dst * (1 - src)`.
    Vignette,
    /// `GUI_NAUSEA_OVERLAY`: additive.
    Nausea,
    /// `CROSSHAIR`: `BlendFunction.INVERT`, the colour under it inverted.
    Crosshair,
}
impl Blend {
    pub fn pipeline(self) -> &'static str {
        match self {
            Blend::Textured => "pipeline/gui_textured",
            Blend::Vignette => "pipeline/vignette",
            Blend::Nausea => "pipeline/gui_nausea_overlay",
            Blend::Crosshair => "pipeline/crosshair",
        }
    }
}
/// One corner of a coloured GUI triangle: a position in GUI pixels and a straight-alpha ARGB
/// colour (`0xAARRGGBB`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
// exhaustive: plain value of two public fields
#[derive(horizon_mod_api_macros::Wire)]
pub struct GuiVertex {
    /// Corner position `[x, y]` in GUI pixels.
    pub pos: [f32; 2],
    /// Corner colour as straight-alpha ARGB (`0xAARRGGBB`).
    pub argb: u32,
}
/// One `GuiGraphicsExtractor` call.
/// Text deeper than 512 nodes refuses the whole command buffer at the game boundary.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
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
    /// for a standalone texture outside the GUI atlas. `id` is the exact resource path
    /// (`assets/<namespace>/<path>`) from the active resource stack, never rewritten;
    /// a missing or undecodable image draws vanilla's missing texture in place.
    Texture {
        id: Identifier,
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

/// Why [`DrawContext::gui_paint_checked`](crate::DrawContext::gui_paint_checked) refused a
/// command buffer before applying any draw.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiPaintError {
    /// A [`GuiDraw::Text`] failed text form validation.
    Text(TextFormError),
    /// A [`GuiDraw::Texture`] had a zero texture dimension (`tex[0] == 0` or `tex[1] == 0`)
    /// or a non-finite `uv` coordinate, so its UVs would not be finite.
    TextureSize,
}
impl std::fmt::Display for GuiPaintError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(err) => err.fmt(f),
            Self::TextureSize => {
                f.write_str("texture draw has a zero texture size or non-finite UV")
            }
        }
    }
}
impl std::error::Error for GuiPaintError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Text(err) => Some(err),
            Self::TextureSize => None,
        }
    }
}
impl From<TextFormError> for GuiPaintError {
    fn from(err: TextFormError) -> Self {
        Self::Text(err)
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum HeartKind {
    Normal,
    Poisoned,
    Withered,
    Frozen,
}
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct HealthInputs {
    /// `Hud.tickCount`.
    pub tick: i32,
    /// `Util.getMillis()` now.
    pub millis: i64,
    pub health: f32,
    pub max_health: f32,
    pub absorption: f32,
    pub armor: i32,
    pub food: i32,
    pub saturation: f32,
    pub kind: HeartKind,
    pub regeneration: bool,
    pub hunger: bool,
    pub hardcore: bool,
    /// `damageCooldownTime > 0`.
    pub damage_cooldown: bool,
    /// `getAirSupply`, `getMaxAirSupply`, `isEyeInFluid(WATER)`.
    pub air: i32,
    pub max_air: i32,
    pub under_water: bool,
    /// `getVehicleMaxHearts` of the ridden living vehicle (0 = none).
    pub vehicle_hearts: i32,
}
