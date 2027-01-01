//! 2D overlay: one atlas holding GUI sprites, the bitmap font, item and block
//! textures, and a batch of textured quads in GUI pixels (vanilla's automatic
//! GUI scale is applied when drawing).
use crate::{Result, gfx::hud_coverage::Pipeline, resource_source::ResourceSource};
use horizon_assets::animation::AnimationMetadata;
use smallvec::SmallVec;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use wgpu::util::DeviceExt;

pub use model_reducing::set_mod_namespaces;
use model_reducing::{
    MAX_ATLAS_TEXELS, decode_sizes, full_size_sprites, halved_times, mod_namespaces,
    reducible_model_sprites, scaled,
};

mod animate;
#[cfg(test)]
mod atlas_32x_tests;
#[cfg(test)]
mod atlas_limit_tests;
pub mod cit_glint;
mod clip_corner;
pub(crate) mod copy_sprites;
pub mod decode_cache;
pub mod dynamic_textures;
mod gui_sprite;
pub use gui_sprite::gui_id;
mod item_pictures;
#[cfg(test)]
mod material_name_tests;
mod menu_pictures;
mod model_reducing;
mod pack_sprites;
pub use pack_sprites::GuiAtlasLayout;
pub(crate) use pack_sprites::GuiQuad;
mod pack_text;
pub mod pictures;
pub use item_pictures::ItemPictureFace;
pub(crate) mod sprite_modifiers;
mod tint;
pub use tint::{multiply_abgr, rgba};

mod atlas;
mod batch;
mod image_decode;
mod renderer;
mod text;

pub use atlas::{MISSING_SPRITE, dump_atlas};
use atlas::{
    PackedImage, animation_of, bitmap_font_textures, first_frame, gui_sprite_fits_atlas,
    is_gui_sprite, walked_minecraft_texture, wrap_border,
};
#[cfg(test)]
use atlas::{
    budgeted, cem_base_textures, cit_sprites, galactic_widths, is_companion_map,
    orphaned_companions, within_budget,
};
#[cfg(test)]
use batch::clip_polygon;
#[cfg(test)]
use image_decode::{ImageFormat, check_fetched_size, check_png_size};
#[cfg(test)]
pub(crate) use image_decode::{claimed_size_png, grey_png};
pub use image_decode::{decode, decode_bytes, decode_image_bytes, png_bytes_size};
use image_decode::{decode_resource, png_size};
pub(crate) use image_decode::{read_png, resample_rgba};
use renderer::{GUI_ADDITIVE, GUI_INVERT, item_normal};
#[cfg(test)]
use renderer::{HudUniform, hud_pass_runs};
use text::stamp_text_effect;
#[cfg(test)]
use text::{is_plain_ltr_ascii, prepare_glyphs_ascii, prepare_glyphs_general};
/// A sprite's atlas region, and its size in GUI pixels: the size of the
/// default resources' texture of that name, whatever the resolution of the
/// pack that replaced it (vanilla's GUI code draws in those units: `blit`
/// divides by the texture size it is given, sprites by their `gui.scaling`
/// size). Textures the default resources lack keep their own size.
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    /// The region's size in texels of an atlas this large.
    pub fn texels(&self, (width, height): (u32, u32)) -> (u32, u32) {
        (
            ((self.u1 - self.u0) * width as f32).round() as u32,
            ((self.v1 - self.v0) * height as f32).round() as u32,
        )
    }
}
/// `TextureMetadataSection`'s `blur` and `clamp`: how vanilla samples a
/// standalone texture (`ReloadableTexture.setSampler`: linear rather than
/// nearest filtering, clamp-to-edge rather than repeat addressing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureFlags {
    pub blur: bool,
    pub clamp: bool,
}
impl TextureFlags {
    /// The `texture` section of a `.png.mcmeta` file, if it sets either flag.
    pub fn from_mcmeta(json: &str) -> Option<Self> {
        let meta: serde_json::Value = crate::packs::first_json(json.as_bytes()).ok()?;
        let section = meta.get("texture")?;
        let flag = |key| section.get(key).and_then(serde_json::Value::as_bool) == Some(true);
        let flags = Self {
            blur: flag("blur"),
            clamp: flag("clamp"),
        };
        (flags != Self::default()).then_some(flags)
    }
    /// Strict `TextureMetadataSection` parse for standalone textures: returns `None` when
    /// the `.mcmeta` is not a JSON object or its `texture` section is malformed.
    pub fn parse_mcmeta(bytes: &[u8]) -> Option<Self> {
        let meta: serde_json::Value = crate::packs::first_json(bytes).ok()?;
        let obj = meta.as_object()?;
        let Some(section) = obj.get("texture") else {
            return Some(Self::default());
        };
        let section = section.as_object()?;
        let blur = match section.get("blur") {
            None => false,
            Some(v) => v.as_bool()?,
        };
        let clamp = match section.get("clamp") {
            None => false,
            Some(v) => v.as_bool()?,
        };
        Some(Self { blur, clamp })
    }
}

/// `MissingTextureAtlasSprite.generateMissingImage` / `TextureContents.createMissing`:
/// 16x16 RGBA8, magenta and black quarters.
pub(crate) fn missing_image() -> Vec<u8> {
    (0..256)
        .flat_map(|i| match (i / 16 < 8) ^ (i % 16 < 8) {
            true => [248, 0, 248, 255],
            false => [0, 0, 0, 255],
        })
        .collect()
}
pub struct HudAtlas {
    pictures: std::sync::Mutex<pictures::Cache>,
    pack_sprite_atlas: Option<pack_sprites::PackSpriteAtlas>,
    /// Identity of this packed atlas, used to invalidate cached model UV data
    /// even when a resource reload places sprites at the same coordinates.
    /// Client mods' dynamic textures (`dynamic_textures`) add and remove
    /// sprites without changing it.
    pub revision: u64,
    /// RGBA8, `width` by `height`, as built: empty once `pack_pixels` has
    /// compressed them (read them through `pixels()`).
    pub pixels: Vec<u8>,
    /// `pixels` compressed (lz4) on a thread of its own once the renderer
    /// has uploaded them: only rebuilding a renderer reads them again.
    packed: Option<Arc<OnceLock<Vec<u8>>>>,
    /// The width each Standard Galactic letter uses in `font/ascii_sga`'s
    /// cell, by ASCII code (the enchanting table's text), read when built.
    pub galactic_widths: [u16; 128],
    pub width: u32,
    pub height: u32,
    pub sprites: HashMap<String, Rect>,
    /// GUI sprites published by `minecraft:gui` (`assets/minecraft/atlases/gui.json`, including
    /// mod sprite sources), keyed by canonical GUI id (`container/slot`, `mymod:panel`): `Some`
    /// for a live sprite, `None` for one removed by a filter/`Remove` or whose origin failed.
    pub gui_sprites: HashMap<String, Option<Rect>>,
    /// The controller art filtered to the size a view at GUI scale 1 shows it, by the
    /// sprite it belongs to: the packed art is twice the
    /// drawn size, so scale 2 samples it whole while scale 1 would halve it again and
    /// nearest sampling would drop a pack art's thin strokes.
    pub at_scale_one: HashMap<String, Rect>,
    /// Resolved player-profile names and UUIDs for inline head components.
    pub object_skins: HashMap<String, String>,
    pub object_skins_revision: u64,
    /// Sprites with a 0 < alpha < 255 texel (`SpriteContents.transparency().hasTranslucent`),
    /// which puts their particles on vanilla's translucent layer.
    pub translucent: HashSet<String>,
    /// Sprites whose `.png.mcmeta` sets `blur` or `clamp`; the others
    /// sample as vanilla's defaults (nearest, repeat).
    pub flags: HashMap<String, TextureFlags>,
    /// Every animated block or item sprite the atlas packs: its atlas rect
    /// and the mcmeta-driven frame list, re-uploaded into the rect as the
    /// frames turn (vanilla's stitched atlas animates all of these).
    pub sprite_animations: Vec<(Rect, crate::sprites::SpriteAnimation)>,
    /// The default font (bitmap sheets in this atlas, unifont rasterized on demand).
    pub font: crate::font::Font,
    /// `misc/enchanted_glint_item` as its own image: vanilla's `GlintSampler`
    /// repeats it per pixel, which one sprite inside this atlas cannot.
    pub glint: (Vec<u8>, u32, u32),
    /// `misc/enchanted_glint_armor`, the armour layers' `GlintSampler`.
    pub glint_armor: (Vec<u8>, u32, u32),
    pub text_shaders: crate::gfx::core_text::TextShaders,
    pub(crate) model_shaders: crate::gfx::core_models::ModelShaders,
    /// A resource pack's own `core/rendertype_lines` shader for the block outline, translated;
    /// none draws the outline natively.
    pub lines_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/sky` and `core/stars`, when a pack replaces them.
    pub sky_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    pub stars_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/position_color` (`RenderPipelines.SUNRISE_SUNSET`).
    pub sunrise_shader: Option<Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/position_tex_color` on the underwater overlay
    /// (`RenderPipelines.BLOCK_SCREEN_EFFECT`, `gfx::core_water`).
    pub water_shader: Option<Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/gui` (`RenderPipelines.GUI` and its blend variants).
    pub gui_shader: Option<Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/lightmap`, which draws the lightmap texture in place of the CPU
    /// formula (`RenderPipelines.LIGHTMAP`).
    pub lightmap_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/position_tex_color` (`RenderPipelines.GUI_TEXTURED`).
    pub blit_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' Polytone screen sprite modifiers.
    pub sprite_modifiers: std::sync::Arc<sprite_modifiers::SpriteModifiers>,
    /// The packs' OptiFine random entity textures, whose variants this atlas packs.
    pub random_textures: horizon_optifine::random_textures::RandomTextures,
    /// Their emissive overlays (`_e`), packed here too.
    pub emissive: std::sync::Arc<horizon_optifine::emissive::Emissive>,
    /// ETF's blinking frames (`_blink`), packed here too.
    pub blinks: horizon_optifine::blink::Blinks,
    /// Of the shared atlas's textures, their LabPBR normal and specular maps as paged maps
    /// (`paged_maps.rs`), read while loading for shader packs (`sprites::labpbr_maps`).
    pub material_maps: std::sync::Arc<[Option<crate::paged_maps::PagedMap>; 2]>,
    /// The rain's and the snow's visible streaks (`weather::atlas_streaks`), read when built.
    pub(crate) weather_streaks: [Option<Vec<[u32; 4]>>; 2],
    /// The white texel flat fills sample (also `hud_kit::shapes`).
    pub(crate) white: Rect,
    /// Standalone sprite handles for inline text objects, separate from atlas UVs.
    pub dynamic_sprites: HashMap<String, u32>,
    /// Sampled palette of vanilla 26.3's `gui/title/edition` when Horizon
    /// rebuilt it as "RUST EDITION"; `None` when a resource pack supplied its own.
    pub edition_palette: Option<crate::title_edition::Palette>,
}
/// Atlas rows reserved for glyphs rasterized at run time.
pub const GLYPH_ROWS: u32 = 512;
/// The atlas's height is a multiple of this. Whole pages of [`paged_maps`](crate::paged_maps)
/// and few enough spare rows: at 4096 texels wide, 1024 rows are 16 MB.
const ROW_STEP: u32 = 256;
/// The largest atlas side of the GPUs Horizon runs on: Apple silicon, RADV and
/// Intel allow 16384; NVIDIA 32768. Also the side the atlas falls back to until
/// a renderer has opened (a headless test), before the device's own limit is
/// noted.
pub const MAX_ATLAS_SIZE: u32 = 16384;
/// The largest atlas side Horizon ever lays out, whatever a device reports:
/// NVIDIA's 32768 `max_texture_dimension_2d` (a 32768² RGBA atlas is 4 GiB).
/// A device reporting more than that is absurd, and is capped here.
pub const MAX_ATLAS_SIDE: u32 = 32768;
/// The most RGBA bytes the atlas may take, whatever side the device allows: it is built in
/// memory and then held again by the GPU, and a 32768² one would be 4 GiB. 1 GiB is a full
/// [`MAX_ATLAS_SIZE`] atlas, what was already uploaded before: no out-of-memory error scope
/// surrounds the texture's creation, so a larger one would end the game on a small GPU.
const MAX_ATLAS_BYTES: usize = 1 << 30;
/// The RGBA bytes of a `width` x `height` atlas. None past [`MAX_ATLAS_BYTES`].
fn atlas_bytes(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
        .filter(|&bytes| bytes <= MAX_ATLAS_BYTES)
}
/// The opened device's `max_texture_dimension_2d`, noted by `Renderer::new`
/// (`gfx.rs`): a resource load runs on its own threads and reads it here, as it
/// reads the adapter's sprite arrays there. Until a renderer has opened (a
/// headless test), [`MAX_ATLAS_SIZE`].
static ATLAS_TEXTURE_LIMIT: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(MAX_ATLAS_SIZE);
/// `gpu_limit` as an atlas side: at least a texel, at most [`MAX_ATLAS_SIDE`].
fn clamp_atlas_limit(gpu_limit: u32) -> u32 {
    gpu_limit.clamp(1, MAX_ATLAS_SIDE)
}
/// Note the device's texture limit for the atlases built from now on
/// (`Renderer::new`, before it wakes the loads waiting for its adapter).
pub(crate) fn note_atlas_limit(gpu_limit: u32) {
    ATLAS_TEXTURE_LIMIT.store(
        clamp_atlas_limit(gpu_limit),
        std::sync::atomic::Ordering::Relaxed,
    );
}
/// The largest atlas side a pack may lay out: the GPU's limit, at most
/// [`MAX_ATLAS_SIDE`].
pub fn atlas_limit() -> u32 {
    clamp_atlas_limit(ATLAS_TEXTURE_LIMIT.load(std::sync::atomic::Ordering::Relaxed))
}
/// 128x128 atlas slots for map textures. A lobby paints its signs as walls of
/// framed maps, so the pool holds a wall; too few slots re-upload every map
/// every frame. 26.3's `MapTextureManager` keeps a texture per map instead.
pub const MAP_SLOTS: usize = 256;
/// The atlas sprite of map slot `slot` (`horizon/map{slot}`), named once:
/// every map shown asks for its slot's each frame.
pub fn map_slot_sprite(slot: usize) -> Option<&'static str> {
    static NAMES: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| (0..MAP_SLOTS).map(|i| format!("horizon/map{i}")).collect());
    NAMES.get(slot).map(String::as_str)
}
/// The atlas slot the minimap extra draws into.
pub const MINIMAP_SPRITE: &str = "horizon/minimap";
/// A mod's own image (`mod_image`), drawn with `native_sprite`; big
/// enough for a world map's 1024 blocks at a block a pixel.
pub const MOD_IMAGE_SPRITE: &str = "horizon/modimage";
pub const MOD_IMAGE_SIZE: u32 = 1024;
/// Atlas slots for downloaded player skins (`skins/<sha1>`), 64x64 each.
/// Vanilla registers a texture per skin. Here the slots are shared
/// (`skins::SkinSlots`): skins drawn in the last frame keep theirs, and a
/// skin past them shows the default skin until a slot frees up. A server that
/// builds its decorations out of player heads shows hundreds at once, so
/// skins also take the map slots no map has taken yet ([`HudAtlas::skin_slot`]).
pub const SKIN_SLOTS: usize = 128;
/// The 64x64 skins one 128x128 map slot holds.
pub const SKINS_PER_MAP_SLOT: usize = 4;
/// Reused by the visible rows of the classic world selector.
pub const WORLD_ICON_SLOTS: usize = 32;
/// Atlas slots for the pack icons on the pack screen, one per icon drawn
/// (`PackSelectionScreen.loadPackIcon` registers a texture per pack): two lists
/// of 36-pixel rows at GUI scale 2 on a 4K screen still fit.
pub const PACK_ICON_SLOTS: usize = 64;
/// A pack icon slot's side: vanilla's own icons are 128x128.
pub const PACK_ICON_SIZE: u32 = 128;
/// Atlas slots for armour trim textures made at run time (`trims`), each the
/// size of the largest trim texture.
pub const TRIM_SLOTS: usize = 32;

/// Which of a pack's model shaders draw in the level (`HudAtlas::core_models`): `WorldSink`
/// then tags the quads it can hand over to them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoreModels {
    /// `core/item`, for plain item quads.
    pub item: bool,
    /// `core/entity`, for the quads of special models (`ItemQuad::entity_sprite`).
    pub entity: bool,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct HudVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: u32,
    pub depth: f32,
    /// The `GLINT_TEXTURING` UV into the repeating glint texture, unused
    /// unless `uv.x >= 2`.
    pub glint_uv: [f32; 2],
    /// Packed ABGR tint for CIT glint vertices (`hud/tint.rs`): the layer's
    /// texture slot stays in `color`'s red channel and its intensity in alpha,
    /// so the RGB tint `fs_cit_glint` multiplies by rides here instead.
    /// `u32::MAX` (opaque white) leaves the layer's colour unchanged.
    pub cit_tint: u32,
    /// Zero for ordinary vertices, one for native HUD text, two and up for pack font pages.
    /// Pack pages use `glint_uv` for their UV and keep `uv` for native drawing.
    pub text: u32,
}

const NATIVE_HUD_TEXT: u32 = 1;
/// The font page of a GUI-atlas sprite glyph in world text (an atlas `ObjectInfo`): a pack's
/// `core/text` draws it over the atlas (`gfx::core_text`), as vanilla's
/// `RenderTypes.text(atlas)` does. No font page reaches this number.
pub const ATLAS_PAGE: u32 = u32::MAX - NATIVE_HUD_TEXT;

impl HudVertex {
    /// Draw from texture page `page` (at `glint_uv`) where a pack's `core/text` runs.
    pub fn set_font_page(&mut self, page: u32) {
        self.text = page + NATIVE_HUD_TEXT;
    }

    /// Carry a baked font page through the GUI-to-world quad conversion.
    /// The entity shaders use only the first two light bytes for text.
    pub fn world_text_vertex(self, pos: [f32; 3], layer: u32, light: u32) -> crate::mesher::Vertex {
        let [lo, hi, page_a, page_b] = self.text.saturating_sub(NATIVE_HUD_TEXT).to_le_bytes();
        crate::mesher::Vertex {
            pos,
            uv: self.uv,
            layer,
            color: self.color,
            light: (light & 0xffff) | (u32::from(u16::from_le_bytes([lo, hi])) << 16),
            normal: [page_a as i8, page_b as i8, 0, 0],
            glint_uv: self.glint_uv,
        }
    }
}

/// Scale inputs for one view, copied from its owner's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiScale {
    pub requested: u32,
    pub unicode: bool,
}

/// One positioned glyph prepared while drawing HUD text, held in [`HudGlyphScratch`]
/// so text draws reuse one backing buffer across calls.
struct PreparedGlyph {
    x: f32,
    glyph: crate::font::Glyph,
    page: Option<crate::font::PageGlyph>,
    effect: Option<crate::font::PageGlyph>,
    color: u32,
    custom_shadow: Option<u32>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    first: bool,
    advance: f32,
    object: Option<crate::text::InlineObject>,
}

/// Reusable scratch buffer for prepared glyphs across [`HudBatch`] text draws.
///
/// Store one in the HUD owner and pass it to [`HudBatch::text_with_scratch`],
/// [`HudBatch::text_styled_with_scratch`], or [`crate::hud_layout::paint_with_scratch`]
/// so text draws reuse one backing allocation while [`HudBatch`] keeps its public fields.
#[derive(Default)]
pub struct HudGlyphScratch(Vec<PreparedGlyph>);

impl HudGlyphScratch {
    /// Create an empty glyph scratch buffer.
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Clear any staged glyphs while retaining the backing allocation.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Returns `true` when no prepared glyphs are currently staged.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Current backing capacity of the reusable glyph buffer.
    pub fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

/// A scale about a point and then a move, in GUI px.
#[derive(Clone, Copy)]
struct Placement {
    origin: [f32; 2],
    scale: f32,
    offset: [f32; 2],
}

impl Placement {
    /// Where the coordinate `at` of `axis` goes.
    fn at(self, axis: usize, at: f32) -> f32 {
        self.origin[axis] + (at - self.origin[axis]) * self.scale + self.offset[axis]
    }
}

/// One frame of overlay geometry in GUI pixels.
pub struct HudBatch {
    /// Where [`HudBatch::draw_transformed`] is putting what is being drawn.
    placement: Option<Placement>,
    pub pictures: Vec<Arc<pictures::Picture>>,
    item_pictures: Vec<Arc<item_pictures::ItemPicture>>,
    pub vertices: Vec<HudVertex>,
    pub scale: f32,
    pub width: f32,
    pub height: f32,
    /// Glyph pixels to upload into the atlas before drawing.
    pub patches: Vec<crate::font::Patch>,
    /// Vertex ranges with another blend or depth/scissor state, in order.
    pub blends: Vec<(std::ops::Range<u32>, Blend)>,
    next_scene_pass: u32,
    /// The textures and time of the `Blend::EndPortal` runs.
    pub end_portal: EndPortalFill,
    /// `options.glintStrength` for the glint pass (`GlintAlpha`).
    pub glint_alpha: f32,
    /// PvP & HUD's glint colour (`pvp::Tweaks::glint_texel`), 0 for vanilla's.
    pub glint_colour: u32,
    /// A resource pack text shader's `GameTime`: the day's fraction
    /// (`gameTime % 24000` and the partial tick, over 24000).
    pub game_time: f32,
    pub(crate) text_blocks: Vec<[u8; 256]>,
    /// Screen's first vertex: the preceding HUD is part of its blurred background.
    pub blur_at: u32,
    /// Player object profiles encountered while painting text this frame.
    pub inline_profiles: Vec<std::sync::Arc<serde_json::Value>>,
    /// The stock HUD's hotbar origin while that layer is drawing and in its post hooks.
    pub stock_hotbar_origin: Option<[f32; 2]>,
    /// Queued dynamic-texture mutations to apply into `dynamic_store` before drawing.
    pub dynamic_commands: Vec<dynamic_textures::DynamicTextureCommand>,
    /// Shared GPU dynamic-texture store for `Blend::DynamicTexture` and `Blend::DepthDynamicTexture`.
    pub dynamic_store:
        Option<std::sync::Arc<std::sync::Mutex<dynamic_textures::DynamicTextureGpuStore>>>,
}

impl HudBatch {
    pub fn rect_uv(&mut self, x: f32, y: f32, w: f32, h: f32, r: Rect, color: u32) {
        self.quad(
            [[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
            color,
        );
    }

    /// `GuiGraphicsExtractor.fill`: a solid rectangle on `RenderPipelines.GUI`.
    pub fn fill(&mut self, atlas: &HudAtlas, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.fill_with(atlas, [x, y, w, h], color, GuiFill::Alpha);
    }
}

/// How a GUI scene overlay compares against the scene's opaque depth.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayDepth {
    /// Hide pixels behind scene geometry.
    Tested,
    /// Draw regardless of scene geometry.
    ThroughWalls,
}

/// How a run of HUD vertices blends and tests depth.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blend {
    Picture(u64),
    /// A client mod's standalone dynamic GPU texture, keyed by handle.
    DynamicTexture(u32),
    /// Alpha blending with an isolated depth buffer, pixel scissor, and a standalone dynamic GPU texture.
    DepthDynamicTexture([u32; 4], u32, Option<u32>),
    /// `BlendFunction.TRANSLUCENT`.
    Alpha,
    /// `BlendFunction.INVERT` (`RenderPipelines.CROSSHAIR`, `GUI_INVERT`).
    Invert,
    /// `BlendFunction.ADDITIVE` (`RenderPipelines.GUI_TEXT_HIGHLIGHT`).
    Additive,
    /// `SRC_ALPHA, ONE` for color; leave destination alpha unchanged.
    AlphaAdd,
    /// `dst - src * src_alpha` for color; leave destination alpha unchanged.
    AlphaSubtract,
    /// Alpha blending with an isolated depth buffer and a pixel scissor.
    Depth([u32; 4]),
    /// The glint over the `Depth` run before it with the same scissor, in its
    /// pass: `RenderPipelines.GLINT`'s additive blend, depth tested against the
    /// model and never written.
    DepthGlint([u32; 4]),
    /// One run in a scene's isolated depth pass. `overlay` is `None` for its
    /// depth-writing base geometry, or the depth test for a read-only overlay.
    DepthScene {
        clip: [u32; 4],
        pass: u32,
        overlay: Option<OverlayDepth>,
    },
    /// `RenderPipelines.VIGNETTE`: the destination darkened by the texture
    /// (`ZERO, ONE_MINUS_SRC_COLOR`). Sampled smoothly, as the credits vignette is.
    Vignette,
    /// The same blend for a GUI sprite: sharp texels, the fully transparent ones left out.
    SpriteVignette,
    /// `RenderPipelines.END_PORTAL` as a GUI fill: the End portal's layers
    /// projected from the screen (`HudBatch::end_portal` sets the textures).
    EndPortal,
    /// An OptiFine CIT glint layer (`cit_glint`), blended as entry `n` of
    /// `GlintTextures::blends` says.
    CitGlint(u8),
    /// `RenderPipelines.GUI` (or its blend variants), with an optional GUI-space scissor.
    GuiFill(GuiFill, Option<[u32; 4]>),
    /// `GuiGraphicsExtractor.blit(GUI_TEXTURED, texture, ...)` as vanilla draws it: one quad
    /// with the blit's own UVs, which the pack's `position_tex_color` draws with picture `id`
    /// as `Sampler0` ([`HudBatch::pack_blit`]).
    PackBlit(u64),
    PackBlitClipped(u64, [u32; 4]),
    /// The same blit as the atlas tiles it draws natively, translucent: drawn unless the pack's
    /// shader draws the `PackBlit` of picture `id` after it.
    PackBlitNative(u64),
    /// The oversized item picture `id`, drawn by the pack's `core/position_tex_color`.
    ItemPicture(u64, Option<[u32; 4]>),
    /// The same item drawn straight on the HUD, when its picture could not be made.
    ItemPictureNative(u64, ItemMaterial, Option<[u32; 4]>),
    /// A baked GUI item drawn by the pack's `core/item`.
    ItemModel(ItemMaterial),
    /// [`HudBatch::blur_region`]: not drawn with the batch. The renderer blurs what was drawn
    /// before it under these quads, by the strength whose bits this holds.
    Region(u32),
}

/// The blend selected by `GuiGraphicsExtractor.fill` and `textHighlight`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GuiFill {
    Alpha,
    Invert,
    Additive,
}

/// Where `core/item` finds a sprite: its place in the sheet, and whether that is the blocks one.
pub type ItemSprites = HashMap<String, (Rect, bool)>;

/// What `core/item` is bound with for a GUI item's face.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ItemMaterial {
    /// `Lighting.Entry.ITEMS_3D`, else `ITEMS_FLAT`.
    pub block_light: bool,
    /// The sprite is on the blocks atlas (`Sheets.cutoutBlockItemSheet`), not the items one.
    pub blocks: bool,
}

impl Blend {
    fn core_scissor(self) -> Option<[u32; 4]> {
        match self {
            Self::GuiFill(_, clip)
            | Self::ItemPicture(_, clip)
            | Self::ItemPictureNative(_, _, clip) => clip,
            Self::PackBlitClipped(_, clip) => Some(clip),
            _ => None,
        }
    }

    fn depth_clip(self) -> Option<[u32; 4]> {
        match self {
            Self::Depth(clip)
            | Self::DepthGlint(clip)
            | Self::DepthDynamicTexture(clip, _, _)
            | Self::DepthScene { clip, .. } => Some(clip),
            _ => None,
        }
    }

    fn shares_depth_pass(self, next: Self) -> bool {
        match (self, next) {
            (
                Self::Depth(a)
                | Self::DepthGlint(a)
                | Self::DepthScene { clip: a, .. }
                | Self::DepthDynamicTexture(a, _, Some(_)),
                Self::DepthGlint(b),
            ) => a == b,
            (
                Self::DepthScene {
                    clip: a, pass: p, ..
                }
                | Self::DepthDynamicTexture(a, _, Some(p)),
                Self::DepthScene {
                    clip: b, pass: q, ..
                }
                | Self::DepthDynamicTexture(b, _, Some(q)),
            ) => p == q && a == b,
            _ => false,
        }
    }

    /// Keep vanilla's input vertices intact; its scissor runs after the pack's vertex shader.
    fn scissor_core(&mut self, mut clip: [f32; 4]) {
        if let Some(old) = self.core_scissor() {
            let [x0, y0, x1, y1] = old.map(f32::from_bits);
            clip = [
                x0.max(clip[0]),
                y0.max(clip[1]),
                x1.min(clip[2]),
                y1.min(clip[3]),
            ];
        }
        let clip = clip.map(f32::to_bits);
        *self = match *self {
            Self::GuiFill(mode, _) => Self::GuiFill(mode, Some(clip)),
            Self::PackBlit(id) | Self::PackBlitClipped(id, _) => Self::PackBlitClipped(id, clip),
            Self::ItemPicture(id, _) => Self::ItemPicture(id, Some(clip)),
            Self::ItemPictureNative(id, light, _) => Self::ItemPictureNative(id, light, Some(clip)),
            _ => return,
        };
    }
}
/// What a `Blend::EndPortal` fill samples: the atlas rects (u0, v0, width,
/// height) of `end_sky.png` and `end_portal.png`, and the `GameTime` uniform.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EndPortalFill {
    pub sprites: [[f32; 4]; 2],
    pub game_time: f32,
}

pub struct HudRenderer {
    pictures: HashMap<u64, pictures::GpuPicture>,
    pack_sprite_animation: Option<pack_sprites::Animation>,
    pack_sprite_upload_failed: bool,
    dynamic_groups: HashMap<u32, (u64, wgpu::BindGroup)>,
    dynamic_missing_group: Option<wgpu::BindGroup>,
    pub sprite_animations: Vec<(Rect, crate::sprites::SpriteAnimation, (usize, usize, u32))>,
    /// Which of `sprite_animations` the last `animate` drew.
    pub(crate) changed_sprites: Vec<bool>,
    gpu_animator: Option<animate::HudGpuAnimator>,
    animate_scratch: animate::AnimateScratch,
    /// The shared atlas texture, for run-time glyph uploads.
    pub atlas_texture: Option<wgpu::Texture>,
    pipeline: Pipeline,
    picture_pipeline: Pipeline,
    /// `RenderPipelines.CROSSHAIR`.
    invert_pipeline: Pipeline,
    additive_pipeline: Pipeline,
    alpha_add_pipeline: Pipeline,
    alpha_subtract_pipeline: Pipeline,
    depth_pipeline: Pipeline,
    depth_picture_pipeline: Pipeline,
    depth_overlay_pipeline: Pipeline,
    through_walls_overlay_pipeline: Pipeline,
    /// `RenderPipelines.GLINT` over a GUI model (`Blend::DepthGlint`).
    depth_glint_pipeline: Pipeline,
    vignette_pipeline: Pipeline,
    sprite_vignette_pipeline: Pipeline,
    end_portal_pipeline: Pipeline,
    /// The layout of `group`, which the CIT glint pipelines share.
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    /// The pack's CIT enchantment glints, when it has any.
    cit_glint: Option<cit_glint::CitGlintPass>,
    uniform: wgpu::Buffer,
    buffer: wgpu::Buffer,
    format: wgpu::TextureFormat,
    coverage: bool,
    atlas_view: wgpu::TextureView,
    /// The resource pack's text shader, when it has one that works.
    pack_text: Option<pack_text::PackText>,
    pack_text_grayscale: Option<pack_text::PackText>,
    font_pages: Option<crate::font::FontPages>,
    font_page_sampler: Option<wgpu::Sampler>,
    font_page_generation: u64,
    font_page_groups: Vec<(crate::font::PageKind, Option<wgpu::BindGroup>)>,
    pack_gui: Option<pack_text::PackText>,
    /// The resource pack's `position_tex_color`, when it has one that works, and its bind
    /// group for each picture a `Blend::PackBlit` reads.
    pack_blit: Option<pack_text::PackText>,
    pack_blit_groups: HashMap<u64, wgpu::BindGroup>,
    pub(crate) pack_item: Option<crate::gfx::core_models::Gui>,
    item_pictures: item_pictures::Pictures,
    /// Target pixels per window pixel: above 1 for a screenshot drawn larger than the
    /// window (`Renderer::screenshot_quality`).
    pub zoom: f32,
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn test_atlas() -> HudAtlas {
    HudAtlas::build(&ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap()
}

#[cfg(test)]
#[path = "hud/coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod transform_since_tests {
    use super::*;

    #[test]
    fn a_transform_moves_the_scissors_with_what_was_drawn() {
        let mut batch = HudBatch::scratch([320, 240]);
        batch.scale = 2.0;
        let quad = |batch: &mut HudBatch| {
            batch.quad(
                [[10.0, 20.0], [30.0, 20.0], [30.0, 40.0], [10.0, 40.0]],
                [[0.0; 2]; 4],
                u32::MAX,
            );
        };
        let clip = [10.0_f32, 20.0, 30.0, 40.0].map(f32::to_bits);
        // Both runs share the blend, so they are coalesced into one.
        quad(&mut batch);
        batch.blend_since(0, Blend::GuiFill(GuiFill::Alpha, Some(clip)));
        batch.draw_transformed([10.0, 20.0], 0.5, [4.0, -30.0], |batch| {
            quad(batch);
            batch.blend_since(6, Blend::GuiFill(GuiFill::Alpha, Some(clip)));
            quad(batch);
            batch.depth_since(12, [10.0, 20.0, 30.0, 40.0]);
        });

        assert_eq!(batch.vertices[0].pos, [10.0, 20.0]);
        assert_eq!(batch.vertices[6].pos, [14.0, -10.0]);
        let moved = [14.0_f32, -10.0, 24.0, 0.0].map(f32::to_bits);
        assert_eq!(
            batch.blends,
            [
                (0..6, Blend::GuiFill(GuiFill::Alpha, Some(clip))),
                (6..12, Blend::GuiFill(GuiFill::Alpha, Some(moved))),
                // In pixels, two a GUI px; what goes above the screen is cut off.
                (12..18, Blend::Depth([28, 0, 20, 0])),
            ]
        );
    }
}

#[cfg(test)]
mod transform_depth_tests {
    use super::*;

    #[test]
    fn a_depth_scissor_is_cut_from_the_clip_where_it_ends_up() {
        let mut batch = HudBatch::scratch([320, 240]);
        batch.scale = 1.0;
        batch.draw_transformed([0.0, 0.0], 4.0, [100.0, 0.0], |batch| {
            batch.quad([[0.0; 2]; 4], [[0.0; 2]; 4], u32::MAX);
            batch.depth_since(0, [10.7, 20.7, 26.7, 36.7]);
            // Left of the screen before the move, on it after.
            batch.quad([[0.0; 2]; 4], [[0.0; 2]; 4], u32::MAX);
            batch.depth_since(6, [-20.0, 0.0, -4.0, 16.0]);
        });
        assert_eq!(
            batch.blends,
            [
                (0..6, Blend::Depth([142, 82, 64, 64])),
                (6..12, Blend::Depth([20, 0, 64, 64])),
            ]
        );
    }
}
