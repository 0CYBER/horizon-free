//! Still-fluid boxes drawn by block entity, mob and player submit hooks
//! ([`BlockEntityDrawContext::fluid_box`](crate::BlockEntityDrawContext::fluid_box)) and
//! still-fluid appearance queries
//! ([`ClientRenderClientHost::fluid_look`](crate::prelude::ClientRenderClientHost::fluid_look)).

/// Still-fluid appearance resolved by the engine for
/// [`BlockEntityDrawContext::fluid_box`](crate::BlockEntityDrawContext::fluid_box) and returned by
/// [`ClientRenderClientHost::fluid_look`](crate::prelude::ClientRenderClientHost::fluid_look).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct FluidLook {
    /// Stitched blocks-atlas sprite key (`minecraft:` stripped, e.g. `block/water_still`,
    /// `block/lava_still`, `missingno`; mod namespaces kept, e.g. `mymod:block/honey`). Pass
    /// directly to [`ClientRenderClientHost::texture_sprites`](crate::prelude::ClientRenderClientHost::texture_sprites).
    pub sprite: String,
    /// `0xAARRGGBB` tint colour.
    pub tint: u32,
    /// Block light level (`0..=15`).
    pub light: u8,
}

impl FluidLook {
    /// Construct a [`FluidLook`] from its blocks-atlas sprite key, `0xAARRGGBB` tint, and block
    /// light level (`0..=15`; a higher level is clamped to 15).
    #[inline]
    pub fn new(sprite: impl Into<String>, tint: u32, light: u8) -> Self {
        Self {
            sprite: sprite.into(),
            tint,
            light: light.min(15),
        }
    }
}

/// How [`BlockEntityDrawContext::fluid_box`](crate::BlockEntityDrawContext::fluid_box) draws a
/// still fluid: a machine's tank, a basin's contents.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct FluidBoxOptions {
    /// `0xAARRGGBB` drawn in place of the stack's own tint: plain water's `0xFF3F76E4`
    /// (never the biome's water colour) and lava's white. `None` keeps the stack's.
    pub argb: Option<u32>,
    /// Whether the box's bottom face is drawn; the other five always are.
    pub render_bottom: bool,
    /// `TextureAtlasSprite.uvShrinkRatio`, `0.0..=1.0`: how far each face's UVs pull in towards
    /// the sprite's centre. A port passes its sprite's own, 4 over the largest dimension of the
    /// atlas it was stitched into; Horizon keeps block sprites in arrays, so it asks for it.
    pub uv_shrink_ratio: f32,
}

impl FluidBoxOptions {
    /// The stack's own tint, `render_bottom` and `uv_shrink_ratio`. The draw call checks the ratio.
    #[inline]
    pub fn new(render_bottom: bool, uv_shrink_ratio: f32) -> Self {
        Self {
            argb: None,
            render_bottom,
            uv_shrink_ratio,
        }
    }

    /// The same options drawn in `argb` (`0xAARRGGBB`) instead of the stack's tint.
    #[inline]
    pub fn with_argb(self, argb: u32) -> Self {
        Self {
            argb: Some(argb),
            ..self
        }
    }
}

/// Why [`BlockEntityDrawContext::fluid_box`](crate::BlockEntityDrawContext::fluid_box) drew
/// nothing. A refused box appends no geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum FluidBoxError {
    /// The stack is not `minecraft:water` or `minecraft:lava` without components: an
    /// unresolved fluid, another fluid, or one with a component patch.
    UnsupportedFluid,
    /// The loaded resources have no still sprite for the fluid.
    MissingSprite,
    /// A bound is not finite or beyond 1,048,576 blocks, a minimum exceeds its maximum, the
    /// box would tile into more than 65,536 quads, or the shrink ratio is outside `0.0..=1.0`.
    InvalidBox,
}
