//! 2D overlay: one atlas holding GUI sprites, the bitmap font, item and block
//! textures, and a batch of textured quads in GUI pixels (vanilla's automatic
//! GUI scale is applied when drawing).
use crate::{Result, resource_source::ResourceSource};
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
pub fn decode(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    decode_bytes(&horizon_core::prepared_files::read(path)?)
}
/// The image formats [`decode_image_bytes`] reads, told apart by their own
/// leading bytes rather than by a file name: what a server sends has no name,
/// and a name would not be trustworthy anyway.
///
/// The game's own resources are PNG throughout, and so are a resource pack's
/// (vanilla's `NativeImage.read` takes PNG only), so [`decode_bytes`] stays
/// PNG-only. WebP and JPEG are for images fetched from the network (Modrinth
/// project icons in the resource pack browser), which are commonly either.
enum ImageFormat {
    Png,
    /// `RIFF....WEBP`.
    WebP,
    /// Starts with the SOI marker `FF D8`.
    Jpeg,
}

impl ImageFormat {
    /// The format `data` begins with, or `None` for anything else.
    fn sniff(data: &[u8]) -> Option<Self> {
        const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if data.starts_with(&PNG_MAGIC) {
            return Some(Self::Png);
        }
        if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
            return Some(Self::WebP);
        }
        if data.starts_with(&[0xFF, 0xD8]) {
            return Some(Self::Jpeg);
        }
        None
    }
}

/// The most pixels a fetched image may claim: its header alone sizes the
/// buffer, and a hostile one could ask for gigabytes. 4096 x 4096 RGBA is 64 MiB.
const MAX_FETCHED_PIXELS: u64 = 4096 * 4096;

fn check_fetched_size(width: u64, height: u64) -> Result<()> {
    if width * height > MAX_FETCHED_PIXELS {
        return Err(format!("a {width}x{height} image is too large to decode").into());
    }
    Ok(())
}

/// A WebP image as RGBA8. Still frames and animations both decode; an
/// animation gives its first frame, as an animated PNG would.
fn decode_webp(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder =
        image_webp::WebPDecoder::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    check_fetched_size(u64::from(width), u64::from(height))?;
    // Four bytes a pixel whether or not the image carries alpha: the caller
    // always wants RGBA.
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    if decoder.has_alpha() {
        decoder.read_image(&mut rgba).map_err(|e| e.to_string())?;
    } else {
        let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
        decoder.read_image(&mut rgb).map_err(|e| e.to_string())?;
        for (out, pixel) in rgba
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgb.as_chunks::<3>().0)
        {
            out.copy_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    Ok((width, height, rgba))
}

/// A JPEG image as RGBA8. JPEG has no alpha, so every pixel is opaque.
fn decode_jpeg(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = zune_jpeg::JpegDecoder::new(data);
    // The size comes from the headers, before any pixel buffer is made.
    decoder.decode_headers().map_err(|e| e.to_string())?;
    let info = decoder.info().ok_or("the JPEG states no size")?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    check_fetched_size(u64::from(width), u64::from(height))?;
    let pixels = decoder.decode().map_err(|e| e.to_string())?;
    let count = (width as usize) * (height as usize);
    // The decoder gives RGB for a colour image and one byte a pixel for a
    // greyscale one; both become RGBA here.
    let channels = pixels.len().checked_div(count).unwrap_or(0);
    let mut rgba = Vec::with_capacity(count * 4);
    match channels {
        3 => {
            for p in pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        1 => {
            for p in &pixels {
                rgba.extend_from_slice(&[*p, *p, *p, 255]);
            }
        }
        _ => return Err("the JPEG decoded to an unexpected channel count".into()),
    }
    Ok((width, height, rgba))
}

/// An image fetched from the network (PNG, WebP or JPEG) as RGBA pixels. WebP
/// and JPEG go to their own decoders; anything else goes to the PNG reader, so
/// its error is the one reported.
pub fn decode_image_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    match ImageFormat::sniff(data) {
        Some(ImageFormat::WebP) => decode_webp(data),
        Some(ImageFormat::Jpeg) => decode_jpeg(data),
        // A PNG's IHDR states the size before the decoder sizes its pixel
        // buffer, so it is checked there like the WebP and JPEG headers: the
        // PNG reader alone would trust the header and allocate it.
        Some(ImageFormat::Png) | None => {
            if let Some((width, height)) = png_bytes_size(data) {
                check_fetched_size(u64::from(width), u64::from(height))?;
            }
            decode_bytes(data)
        }
    }
}

/// A PNG in memory as RGBA pixels.
pub fn decode_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let (mut reader, mut bytes) = read_png(data)?;
    let info = reader.next_frame(&mut bytes)?;
    let channels = info.color_type.samples();
    let mut rgba = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    for p in bytes[..info.buffer_size()].chunks_exact(channels) {
        rgba.extend(match channels {
            4 => [p[0], p[1], p[2], p[3]],
            3 => [p[0], p[1], p[2], 255],
            2 => [p[0], p[0], p[0], p[1]],
            _ => [p[0], p[0], p[0], 255],
        });
    }
    Ok((info.width, info.height, rgba))
}
/// The most texels of OptiFine random entity variants and custom entity models' textures the
/// entity atlas packs: 2048 rows of its 4096, which keeps the default atlas (4096x5120) under
/// the 8192 rows many GPUs take.
const RANDOM_TEXELS: u64 = 4096 * 2048;
/// The images beside the textures the atlas walks (random variants, custom entity models'
/// textures) and their `overlays` the atlas packs: random variants first, then the custom
/// entity models' textures (`cem`), then every overlay, by name within each, while their sizes
/// add up to at most `budget` texels. A full budget drops glows before looks, and a model's
/// texture before a variant that already drew.
fn budgeted<'a>(
    source: &ResourceSource,
    shadow: Option<&ResourceSource>,
    named: &HashMap<String, String>,
    files: impl Iterator<Item = &'a String>,
    overlays: &HashSet<String>,
    cem: &HashSet<String>,
    budget: u64,
) -> HashSet<String> {
    let mut files: Vec<&String> = files.collect();
    files.sort_by_key(|p| (overlays.contains(*p), cem.contains(*p), *p));
    within_budget(source, shadow, named, &files, budget)
}
/// The CEM folder textures that budget as model textures: every one of `cem` except the
/// companions paired beside them (`companions`, the blink frames and emissive overlays the
/// scans found), which budget with the overlays instead and so never push a model's own
/// texture out. A texture whose name ends in the emissive suffix with no base beside it is
/// no companion anyone paired, so it stays a model texture.
fn cem_base_textures(cem: &[(String, String)], companions: &HashSet<String>) -> HashSet<String> {
    cem.iter()
        .map(|(path, _)| path.clone())
        .filter(|path| !companions.contains(path))
        .collect()
}
/// The companion files of the `named` textures `kept` dropped, walked and named alike: each
/// dropped texture's own file, its blink frames and the emissive overlay of each. A companion
/// in `kept` leaves with its base, and its own companions leave with it. A named file is an
/// orphan only when the scans paired it (`companions`): a model texture or variant whose name
/// merely looks like a companion's stays with the budget's verdict.
fn orphaned_companions(
    named: &HashMap<String, String>,
    companions: &HashSet<String>,
    kept: &HashSet<String>,
    suffix: &str,
) -> HashSet<String> {
    let png = format!("{suffix}.png");
    let mut dropped: Vec<_> = named.keys().filter(|p| !kept.contains(*p)).collect();
    let mut orphans = HashSet::new();
    while let Some(path) = dropped.pop() {
        let Some(stem) = path.strip_suffix(".png") else {
            continue;
        };
        for frame in ["", "_blink", "_blink2"] {
            for child in [format!("{stem}{frame}.png"), format!("{stem}{frame}{png}")] {
                if named.contains_key(&child) && !companions.contains(&child) {
                    continue;
                }
                // Visit each kept companion once to find its own companions.
                let next = kept.get(&child);
                if orphans.insert(child)
                    && let Some(next) = next
                {
                    dropped.push(next);
                }
            }
        }
    }
    orphans
}
/// The widest image `pack` puts in the atlas, but GUI sprites (and fonts, which may be taller).
const MAX_PACKED_WIDTH: u32 = 1024;
/// The tallest image `pack` puts in the atlas, but GUI sprites and fonts.
const MAX_PACKED_HEIGHT: u32 = 512;
/// Whether `pack` takes an image of this size (but GUI sprites and fonts).
fn fits_packed(w: u32, h: u32) -> bool {
    w <= MAX_PACKED_WIDTH && h <= MAX_PACKED_HEIGHT
}
/// Whether a block or item model can draw the sprite `name`: vanilla's blocks and items atlases
/// stitch such a texture at any size, and world item models draw from this atlas.
fn model_texture(name: &str) -> bool {
    let path = name.split_once(':').map_or(name, |(_, path)| path);
    path.starts_with("item/") || path.starts_with("block/")
}
/// The size `pack` gives a texture, from its header and `.mcmeta` alone: an animated strip's
/// first frame (as `first_frame` cuts it), a still image whole; and whether it is animated.
/// `None` when it can't be read.
fn packed_size(source: &ResourceSource, path: &str) -> Option<((u32, u32), bool)> {
    let (w, h) = png_size(source, path)?;
    let mcmeta = source.read_to_string(&format!("{path}.mcmeta")).ok();
    let Some(animation) = animation_of(mcmeta.as_deref()) else {
        return Some(((w, h), false));
    };
    Some((
        strip_frame_size(w, h, Some(&animation)).map_or((w, h), |(fw, fh)| {
            let side = fw.max(fh);
            (side, side)
        }),
        true,
    ))
}
/// The `files` (in order) whose packed sizes add up to at most `budget` texels. One `pack`
/// refuses for its size costs nothing, and one that would pass the budget is left out
/// without charging it, so smaller ones after it still fit. The size gate is `decode_one`'s:
/// a shadowed default's size (`gui_size`, read from `shadow`, as `decode_one` reads it) when
/// the file at `named[file]` has one, the packed size otherwise; the charge is the packed size.
fn within_budget(
    source: &ResourceSource,
    shadow: Option<&ResourceSource>,
    named: &HashMap<String, String>,
    files: &[&String],
    budget: u64,
) -> HashSet<String> {
    let mut texels = 0u64;
    files
        .iter()
        .filter(|p| {
            let ((w, h), animated) = packed_size(source, p).unwrap_or(((0, 0), false));
            let name = named.get(p.as_str());
            let particle =
                name.is_some_and(|n| n.starts_with("particle/") || n.contains(":particle/"));
            let (gw, gh) = if particle {
                (0, 0)
            } else {
                shadow
                    .and_then(|s| {
                        png_size(
                            s,
                            &crate::atlas_sources::texture_resource(name?, "textures"),
                        )
                    })
                    .map(|(dw, dh)| {
                        if animated {
                            let side = dw.min(dh);
                            (side, side)
                        } else {
                            (dw, dh)
                        }
                    })
                    .filter(|&size| size != (w, h))
                    .unwrap_or((w, h))
            };
            let gui = name.is_some_and(|n| is_gui_sprite(n));
            let font = name.is_some_and(|n| n.starts_with("font/")) && gw <= MAX_PACKED_WIDTH;
            if !(gui || font || fits_packed(gw, gh)) {
                return false;
            }
            match texels
                .checked_add(u64::from(w) * u64::from(h))
                .filter(|&total| total <= budget)
            {
                Some(total) => {
                    texels = total;
                    true
                }
                None => false,
            }
        })
        .map(|p| (*p).clone())
        .collect()
}
/// A PNG's width and height from its first 24 bytes (`IHDR`), before any
/// pixel buffer is made.
pub fn png_bytes_size(data: &[u8]) -> Option<(u32, u32)> {
    let header = data.get(..24)?;
    if header[..8] != *b"\x89PNG\r\n\x1a\n" || header[12..16] != *b"IHDR" {
        return None;
    }
    let field = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap_or_default());
    Some((field(16), field(20)))
}
/// A pack PNG's reader, set to give 8-bit samples, and the zeroed buffer its `next_frame` fills;
/// an error when the header claims more pixels than any texture it could fill. The PNG reader
/// trusts the header and leaves this buffer to its caller, so a pack file of a few dozen bytes
/// could otherwise ask for gigabytes and end the game. The header is checked before `read_info`,
/// whose own row-size arithmetic trusts it too. Only the pixel count is bounded, by a full
/// [`MAX_ATLAS_SIZE`] atlas (1 GiB of RGBA): a sheet may be far longer than any texture side
/// (an animation strip of small frames), so sides are checked on what is cut from it.
pub(crate) fn read_png<B: AsRef<[u8]>>(
    bytes: B,
) -> std::result::Result<(png::Reader<std::io::Cursor<B>>, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // As stb_image, which never checks chunk CRCs: packs ship PNGs with wrong ones.
    decoder.ignore_checksums(true);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let (width, height) = decoder
        .read_header_info()
        .map_err(|e| e.to_string())?
        .size();
    check_png_size(width, height)?;
    let reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| format!("a {width}x{height} PNG exceeds the decoder's limits"))?;
    Ok((reader, vec![0; size]))
}
fn check_png_size(width: u32, height: u32) -> std::result::Result<(), String> {
    let atlas = u64::from(MAX_ATLAS_SIZE);
    if u64::from(width) * u64::from(height) > atlas * atlas {
        return Err(format!(
            "a {width}x{height} PNG is larger than any texture it could fill"
        ));
    }
    Ok(())
}
/// A PNG whose header claims `width` x `height` RGBA pixels and whose image data is empty: a
/// few dozen bytes that ask a decoder to reserve memory for every claimed pixel.
#[cfg(test)]
pub(crate) fn claimed_size_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    };
    let mut ihdr = [0; 13];
    ihdr[..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    // 8 bits a channel, RGBA, no interlace.
    ihdr[8] = 8;
    ihdr[9] = 6;
    chunk(b"IHDR", &ihdr);
    // An empty zlib stream.
    chunk(b"IDAT", &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    chunk(b"IEND", &[]);
    png
}
/// A real `width` x `height` RGBA PNG, every pixel opaque grey.
#[cfg(test)]
pub(crate) fn grey_png(width: u32, height: u32) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut encoder = png::Encoder::new(&mut encoded, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels = [128, 128, 128, 255].repeat(width as usize * height as usize);
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    encoded
}
/// A PNG's width and height, from its header alone.
fn png_size(source: &ResourceSource, path: &str) -> Option<(u32, u32)> {
    png_bytes_size(&source.read_head(path, 24).ok()?)
}
fn walk(source: &ResourceSource, directory: &str, out: &mut Vec<String>) {
    out.extend(
        source
            .list(&format!("{directory}/"))
            .into_iter()
            .filter(|name| name.ends_with(".png")),
    );
}
fn decode_resource(source: &ResourceSource, name: &str) -> Result<(u32, u32, Vec<u8>)> {
    decode_cache::decode_cached(&source.read(name)?)
}
fn is_gui_sprite(name: &str) -> bool {
    name.split_once(':')
        .map_or(name, |(_, path)| path)
        .starts_with("gui/")
}

/// A shelf needs a trailing column and row. Blurred sprites also have a
/// wrapped texel on each edge, and glyphs occupy the rows after the shelves.
fn gui_sprite_fits_atlas(w: u32, h: u32, blur: bool) -> bool {
    let border = if blur { 2 } else { 0 };
    u64::from(w) + border < u64::from(MAX_ATLAS_SIZE)
        && u64::from(h) + border + u64::from(GLYPH_ROWS) < u64::from(MAX_ATLAS_SIZE)
}

/// A packed atlas image: sprite name, size and RGBA pixels.
type PackedImage = (String, u32, u32, Vec<u8>);

/// `w`x`h` RGBA texels filtered down to `tw`x`th`, each target texel the average of the
/// source texels whose centres it covers (a 32 texel texture halved averages 2x2 blocks).
/// Alpha is averaged premultiplied, so a transparent texel does not darken the art's edge.
pub(crate) fn resample_rgba(pixels: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((tw * th * 4) as usize);
    let at = |x: u32, y: u32| {
        let i = ((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize;
        [
            f32::from(pixels[i]),
            f32::from(pixels[i + 1]),
            f32::from(pixels[i + 2]),
            f32::from(pixels[i + 3]),
        ]
    };
    for ty in 0..th {
        let y0 = ty as f32 * h as f32 / th as f32;
        let y1 = (ty + 1) as f32 * h as f32 / th as f32;
        let rows = ((y0.floor() as u32)..(y1.ceil() as u32)).filter(|&y| {
            let centre = y as f32 + 0.5;
            centre >= y0 && centre < y1
        });
        let rows: Vec<u32> = rows.collect();
        for tx in 0..tw {
            let x0 = tx as f32 * w as f32 / tw as f32;
            let x1 = (tx + 1) as f32 * w as f32 / tw as f32;
            let (mut sum, mut alpha, mut count) = ([0.0f32; 3], 0.0f32, 0.0f32);
            for &y in &rows {
                for x in (x0.floor() as u32)..(x1.ceil() as u32) {
                    let centre = x as f32 + 0.5;
                    if centre < x0 || centre >= x1 {
                        continue;
                    }
                    let [r, g, b, a] = at(x, y);
                    let a = a / 255.0;
                    sum[0] += r * a;
                    sum[1] += g * a;
                    sum[2] += b * a;
                    alpha += a;
                    count += 1.0;
                }
            }
            let texel = if alpha > 0.0 {
                [
                    (sum[0] / alpha).round() as u8,
                    (sum[1] / alpha).round() as u8,
                    (sum[2] / alpha).round() as u8,
                    (alpha / count.max(1.0) * 255.0).round() as u8,
                ]
            } else {
                [0, 0, 0, 0]
            };
            out.extend_from_slice(&texel);
        }
    }
    out
}
/// A frame of an animated strip at `x, y`, nearest-resampled to the longer
/// side of the frame: array layers are square, as `Sprites::load` keeps them
/// for the world's sprite arrays.
fn strip_frame(pixels: &[u8], stride: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let side = w.max(h);
    let mut out = Vec::with_capacity(side as usize * side as usize * 4);
    for row in 0..side {
        let source_row = y + row * h / side;
        for column in 0..side {
            let at = ((source_row * stride + x + column * w / side) * 4) as usize;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    out
}
/// The `animation` section of a texture's `.mcmeta`.
fn animation_of(mcmeta: Option<&str>) -> Option<AnimationMetadata> {
    let meta: serde_json::Value = crate::packs::first_json(mcmeta?.as_bytes()).ok()?;
    AnimationMetadata::from_json(&meta.get("animation")?.to_string()).ok()
}
/// An animated strip's first frame: the region the mcmeta's frame size picks
/// (`AnimationMetadataSection.frameSize`), which is the top-left square unless
/// it names other dimensions or the frames run along a row.
fn first_frame(
    (w, h, pixels): (u32, u32, Vec<u8>),
    animation: Option<&AnimationMetadata>,
) -> (u32, u32, Vec<u8>) {
    match strip_frame_size(w, h, animation) {
        Some((fw, fh)) => {
            let side = fw.max(fh);
            (side, side, strip_frame(&pixels, w, 0, 0, fw, fh))
        }
        None => (w, h, pixels),
    }
}
/// The frame `first_frame` cuts from a `w`x`h` strip, or `None` when it keeps the whole image.
fn strip_frame_size(w: u32, h: u32, animation: Option<&AnimationMetadata>) -> Option<(u32, u32)> {
    let [fw, fh] = animation.map_or([w.min(h) as i32; 2], |meta| {
        meta.frame_size(w as i32, h as i32)
    });
    match (u32::try_from(fw), u32::try_from(fh)) {
        // A frame whose square no atlas holds keeps the whole image, as frame metadata that
        // doesn't fit does, rather than ask for gigabytes.
        (Ok(fw), Ok(fh))
            if fw > 0
                && fh > 0
                && w.is_multiple_of(fw)
                && h.is_multiple_of(fh)
                && (fw, fh) != (w, h)
                && crate::sprites::check_frames(fw.max(fh), 1).is_ok() =>
        {
            Some((fw, fh))
        }
        _ => None,
    }
}
/// `image` inside a one-texel border copied from its opposite edges, the
/// texels repeat addressing reads past each edge.
fn wrap_border((name, w, h, data): &PackedImage) -> PackedImage {
    let (bw, bh) = (w + 2, h + 2);
    let mut out = Vec::with_capacity((bw * bh * 4) as usize);
    for y in 0..bh {
        let row = (y + h - 1) % h;
        for x in 0..bw {
            let at = ((row * w + (x + w - 1) % w) * 4) as usize;
            out.extend_from_slice(&data[at..at + 4]);
        }
    }
    (name.clone(), bw, bh, out)
}
/// The textures the enabled packs' Custom Item Textures rules draw, beyond those already packed:
/// item rules' textures and their JSON models', armour and elytra rules' textures, under their
/// `cit_assets` ids, with their flags and whether they animate. An animated strip keeps its
/// first frame; a still texture is packed whole. None without `optifine/cit` rules.
fn cit_sprites(
    root: &ResourceSource,
    packed: &[PackedImage],
) -> Vec<(PackedImage, Option<TextureFlags>, bool)> {
    let have: HashSet<&str> = packed.iter().map(|i| i.0.as_str()).collect();
    let rules = crate::cit::load_rules(root);
    let mut ids = crate::cit_assets::item_sprites(&rules);
    if !rules.is_empty() {
        let models = crate::cit_assets::load_models(root, &rules);
        ids.extend(crate::cit_assets::model_sprites(&models));
        ids.extend(crate::cit_armor::armor_sprites(&rules));
    }
    let ids: Vec<String> = ids
        .into_iter()
        // Vanilla's sprites are packed without their namespace, as `sprite_name` looks them up;
        // Horizon's own (`horizon/white`, the run-time slots) are added after, and stay its own.
        .filter(|id| {
            let name = id.strip_prefix("minecraft:").unwrap_or(id);
            !have.contains(name) && !name.starts_with("horizon/")
        })
        .collect();
    // No more than the atlas could ever hold, by their headers, so a pack naming thousands of
    // big textures is cut short before they are decoded, not after. Each is charged what it
    // can be packed as (a strip's frame, or a still image whole), 1024x512 at most since
    // `cit_sprite` refuses more, with a gutter;
    // the glyph rows and the shelves' waste (a tenth) are kept aside.
    let side = u64::from(MAX_ATLAS_SIZE);
    let used: u64 = packed
        .iter()
        .map(|i| u64::from(i.1 + 1) * u64::from(i.2 + 1))
        .sum();
    let mut left = (side * side * 9 / 10).saturating_sub(side * u64::from(GLYPH_ROWS) + used);
    let before = ids.len();
    let ids: Vec<String> = ids
        .into_iter()
        .filter(|id| {
            let path = crate::atlas_sources::texture_resource(id, "textures");
            let Some((w, h)) = png_size(root, &path) else {
                return true;
            };
            let (w, h) = (u64::from(w), u64::from(h));
            if w * h > 1024 * 512 * 64 {
                // Refused by `cit_sprite` without decoding: costs nothing.
                return true;
            }
            // A strip's frame is at most its width squared; a still image is all of it.
            let frame = (w * h).min(w * w).min(1024 * 512) + w + h + 1;
            match left.checked_sub(frame) {
                Some(rest) => {
                    left = rest;
                    true
                }
                None => false,
            }
        })
        .collect();
    if ids.len() < before {
        log::warn!(
            "left out {} custom item textures: more than the atlas holds",
            before - ids.len()
        );
    }
    // Decoded on the threads `pack` decodes the rest on: a big pack names thousands.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = ids.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let workers: Vec<_> = ids
            .chunks(chunk)
            .map(|ids| scope.spawn(|| ids.iter().filter_map(|id| cit_sprite(root, id)).collect()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| {
                w.join().unwrap_or_else(|_| {
                    log::warn!("a custom item texture decoder panicked; its textures are left out");
                    Vec::new()
                })
            })
            .collect()
    })
}
/// One of `cit_sprites`, or `None` (with a warning) when it does not load or is too big.
fn cit_sprite(
    root: &ResourceSource,
    id: &str,
) -> Option<(PackedImage, Option<TextureFlags>, bool)> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    let path = crate::atlas_sources::texture_resource(id, "textures");
    // The limit `pack` keeps every other texture to, for a frame; and from the header first,
    // so an image bigger than 64 such frames is never decoded.
    let fits = |w: u32, h: u32| w <= 1024 && h <= 512;
    if let Some((w, h)) = png_size(root, &path)
        && u64::from(w) * u64::from(h) > 1024 * 512 * 64
    {
        log::warn!("skipped custom item texture {}: {w}x{h}", path);
        return None;
    }
    let image = match decode_resource(root, &path) {
        Ok(image) => image,
        Err(e) => {
            log::warn!("skipped custom item texture {}: {e}", path);
            return None;
        }
    };
    let mcmeta = root.read_to_string(&format!("{path}.mcmeta")).ok();
    let animation = animation_of(mcmeta.as_deref());
    // Only an animation is cut to its first frame: a still CIT texture is drawn whole, and
    // armour layers are twice as wide as they are tall.
    let (w, h, pixels) = match &animation {
        Some(animation) => first_frame(image, Some(animation)),
        None => image,
    };
    if !fits(w, h) {
        log::warn!("skipped custom item texture {}: {w}x{h}", path);
        return None;
    }
    let flags = mcmeta.as_deref().and_then(TextureFlags::from_mcmeta);
    Some(((name.to_owned(), w, h, pixels), flags, animation.is_some()))
}
/// The texture of every `bitmap` font provider. A provider's `file` may name
/// any texture, so a pack's glyph sheet need not live under `textures/font`.
fn bitmap_font_textures(root: &ResourceSource) -> Vec<String> {
    let defs = root
        .namespaces("assets")
        .into_iter()
        .flat_map(|ns| root.list(&format!("assets/{ns}/font/")))
        .filter(|path| path.ends_with(".json"));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for def in defs {
        let Ok(bytes) = root.read(&def) else { continue };
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            continue;
        };
        for p in json["providers"].as_array().into_iter().flatten() {
            if p["type"] != "bitmap" {
                continue;
            }
            let Some(file) = p["file"].as_str() else {
                continue;
            };
            let (ns, path) = file.split_once(':').unwrap_or(("minecraft", file));
            let path = format!("assets/{ns}/textures/{path}");
            if root.contains(&path) && seen.insert(path.clone()) {
                out.push(path);
            }
        }
    }
    out
}

/// Folders of `assets/minecraft/textures/` that [`HudAtlas::pack`] walks for
/// the full atlas. A pack may add others through `atlases/blocks.json`.
const WALKED_TEXTURE_FOLDERS: &[&str] = &[
    "gui",
    "item",
    "block",
    "font",
    "environment",
    "misc",
    "painting",
    "entity",
    "particle",
    "mob_effect",
    "map",
];

fn walked_minecraft_texture(name: &str) -> bool {
    WALKED_TEXTURE_FOLDERS
        .iter()
        .any(|folder| name.starts_with(folder) && name.as_bytes().get(folder.len()) == Some(&b'/'))
}

/// `MissingTextureAtlasSprite`: what a sprite the atlas lacks draws as.
pub const MISSING_SPRITE: &str = "horizon/missing";

/// The used width of each Standard Galactic letter (A-Z, a-z) in the
/// `font/ascii_sga` sheet: one past its last column with a texel that isn't
/// transparent.
fn galactic_widths(
    sprites: &HashMap<String, Rect>,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> [u16; 128] {
    let mut widths = [0u16; 128];
    let Some(sheet) = sprites.get("font/ascii_sga") else {
        return widths;
    };
    let cell = sheet.texels((width, height)).0 / 16;
    let (px, py) = (
        (sheet.u0 * width as f32).round() as u32,
        (sheet.v0 * height as f32).round() as u32,
    );
    for code in (0x41..=0x5Au32).chain(0x61..=0x7A) {
        let (cx, cy) = (px + code % 16 * cell, py + code / 16 * cell);
        let alpha = |x: u32, y: u32| {
            pixels
                .get(((y * width + x) * 4 + 3) as usize)
                .copied()
                .unwrap_or(0)
        };
        widths[code as usize] = (0..cell)
            .rev()
            .find(|&dx| (0..cell).any(|dy| alpha(cx + dx, cy + dy) != 0))
            .map_or(0, |dx| (dx + 1).min(u32::from(u16::MAX)) as u16);
    }
    widths
}
/// `TextureAtlas.dumpContents` (`F3 + S`, vanilla's "dynamic textures"): the atlas
/// written as `name.png` beside `name.txt`, every sprite in name order with its
/// rect in texels (`dumpSpriteNames`). Vanilla names each file after its atlas
/// with `/` and `:` as `_` (`Identifier.toDebugFileName`); Horizon packs the GUI,
/// font, particle, map and skin sprites into one atlas, so one file stands in for
/// the atlases vanilla dumps apart.
pub fn dump_atlas(
    dir: &Path,
    name: &str,
    width: u32,
    height: u32,
    pixels: &[u8],
    sprites: &HashMap<String, Rect>,
) -> std::io::Result<PathBuf> {
    // A build whose pixels were freed (`fonts`) has the size and no texels:
    // write nothing rather than a file every reader would reject.
    if pixels.len() != (width as usize) * (height as usize) * 4 {
        return Err(std::io::Error::other(format!(
            "wrong data size, expected {} got {}",
            (width as usize) * (height as usize) * 4,
            pixels.len()
        )));
    }
    fs::create_dir_all(dir)?;
    let png_path = dir.join(format!("{name}.png"));
    let mut encoder = png::Encoder::new(fs::File::create(&png_path)?, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(pixels)
        .map_err(std::io::Error::other)?;
    drop(writer);
    let mut names = sprites.iter().collect::<Vec<_>>();
    names.sort_by(|a, b| a.0.cmp(b.0));
    let mut list = String::new();
    for (sprite, rect) in names {
        let (w, h) = rect.texels((width, height));
        let x = (rect.u0 * width as f32).round() as u32;
        let y = (rect.v0 * height as f32).round() as u32;
        list.push_str(&format!("{sprite}\tx={x}\ty={y}\tw={w}\th={h}\n"));
    }
    fs::write(dir.join(format!("{name}.txt")), list)?;
    Ok(png_path)
}

/// Whether `name` (`gui/icon_n`) is a LabPBR map of a texture beside it (`gui/icon`) that is
/// read as one (`read_maps`): the world's sprites own it, so the atlas does not draw it again.
/// With the maps not read it is an ordinary image like any other.
fn is_companion_map(root: &ResourceSource, name: &str, read_maps: bool) -> bool {
    read_maps
        && name
            .strip_suffix("_n")
            .or_else(|| name.strip_suffix("_s"))
            .is_some_and(|base| {
                root.contains(&crate::atlas_sources::texture_resource(base, "textures"))
            })
}

/// Which of a pack's model shaders draw in the level (`HudAtlas::core_models`): `WorldSink`
/// then tags the quads it can hand over to them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoreModels {
    /// `core/item`, for plain item quads.
    pub item: bool,
    /// `core/entity`, for the quads of special models (`ItemQuad::entity_sprite`).
    pub entity: bool,
}

impl HudAtlas {
    /// The pack's model shaders that draw in the level.
    pub fn core_models(&self) -> CoreModels {
        CoreModels {
            item: self.model_shaders.has_world_item(),
            entity: self.model_shaders.has_entity(),
        }
    }
    /// Whether a pack's `core/item` draws GUI items.
    pub fn has_item_shader(&self) -> bool {
        self.model_shaders.has_item()
    }
    /// `TextureAtlas.dumpContents` for this atlas: `dir` is `screenshots/debug`,
    /// the folder `TextureUtil.getDebugTexturePath` names.
    pub fn dump_contents(&self, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
        // `pixels()`: the copy `pack_pixels` compressed once the GPU had the
        // atlas, decompressed; vanilla reads the texture back from the GPU.
        let pixels = self.pixels();
        dump_atlas(dir, name, self.width, self.height, &pixels, &self.sprites)
    }

    fn next_revision() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    /// The atlas's pixels: as built, or uncompressed again after
    /// `pack_pixels` (a renderer being rebuilt).
    pub fn pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        let Some(packed) = self.packed.as_ref().filter(|_| self.pixels.is_empty()) else {
            return std::borrow::Cow::Borrowed(&self.pixels);
        };
        let size = (self.width * self.height * 4) as usize;
        std::borrow::Cow::Owned(
            lz4_flex::decompress_size_prepended(packed.wait())
                .ok()
                .filter(|p| p.len() == size)
                .unwrap_or_else(|| vec![0; size]),
        )
    }
    /// Keep the pixels compressed from now on, once a renderer has them: the
    /// window's GPU holds the atlas, and a copy as built only serves a
    /// renderer made again (another window, a lost device, another graphics
    /// API). They are compressed on a thread of their own; `pixels()` waits
    /// for it.
    pub fn pack_pixels(&mut self) {
        if self.pixels.is_empty() || self.packed.is_some() {
            return;
        }
        let raw = Arc::new(std::mem::take(&mut self.pixels));
        let slot = Arc::new(OnceLock::new());
        let (job_raw, job_slot) = (raw.clone(), slot.clone());
        let spawned = std::thread::Builder::new()
            .name("Atlas packing".into())
            .spawn(move || {
                let _ = job_slot.set(lz4_flex::compress_prepend_size(&job_raw));
            });
        if spawned.is_err() {
            let _ = slot.set(lz4_flex::compress_prepend_size(&raw));
        }
        self.packed = Some(slot);
    }
    /// A sprite, or the missing one when the atlas has no such sprite (an
    /// effect without its icon), as a stitched atlas answers.
    pub fn sprite_or_missing(&self, name: &str) -> Option<Rect> {
        self.sprites
            .get(name)
            .or_else(|| self.sprites.get(MISSING_SPRITE))
            .copied()
    }
    pub fn clear_object_skins(&mut self) {
        self.object_skins.clear();
        self.object_skins_revision = Self::next_revision();
    }
    /// Keep a ready profile skin when another source only has its default.
    pub fn set_object_skin(&mut self, key: String, skin: String) {
        use std::collections::hash_map::Entry;
        if self.object_skins.len() >= 1024 && !self.object_skins.contains_key(&key) {
            self.clear_object_skins();
        }
        match self.object_skins.entry(key) {
            Entry::Occupied(entry)
                if skin.starts_with("entity/player/") && self.sprites.contains_key(entry.get()) => {
            }
            Entry::Occupied(mut entry) => {
                if entry.get() != &skin {
                    entry.insert(skin);
                    self.object_skins_revision = Self::next_revision();
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(skin);
                self.object_skins_revision = Self::next_revision();
            }
        }
    }
    /// A font glyph's atlas cell (8x8 GUI pixels) and advance.
    pub fn glyph(&self, ch: char) -> Option<(Rect, f32)> {
        let g = self.font.glyph(ch);
        g.rect.map(|rect| (rect, g.advance))
    }
    /// A font glyph in the default font: its atlas cell (none for blank
    /// glyphs such as the space), its box and advance.
    pub fn glyph_cell(&self, ch: char) -> crate::font::Glyph {
        self.font.glyph(ch)
    }
    pub fn build(root: &ResourceSource) -> Result<Self> {
        Self::build_over(root, root)
    }
    /// The atlas of a resource root that layers packs over `defaults` (the
    /// game's own resources), whose textures give the sprites' GUI sizes.
    pub fn build_over(root: &ResourceSource, defaults: &ResourceSource) -> Result<Self> {
        Self::build_over_with_image(root, defaults, false)
    }
    /// The atlas above, with a slot for a client mod's own image
    /// Packs the shared HUD atlas, reserving the single-slot `MOD_IMAGE_SPRITE` (`horizon/modimage`)
    /// only when `mod_image` says a client mod is loaded, native or wasm.
    pub fn build_over_with_image(
        root: &ResourceSource,
        defaults: &ResourceSource,
        mod_image: bool,
    ) -> Result<Self> {
        let mut atlas = Self::pack(
            root,
            defaults,
            WALKED_TEXTURE_FOLDERS,
            true,
            mod_image,
            None,
        )?;
        pack_text::load_shaders(&mut atlas, root, defaults);
        if atlas.blit_shader.is_some() && !atlas.gui_sprites.is_empty() {
            atlas.pack_sprite_atlas = pack_sprites::PackSpriteAtlas::new(&atlas);
        }
        atlas.model_shaders = crate::gfx::core_models::ModelShaders::load(root, defaults);
        atlas.sprite_modifiers = std::sync::Arc::new(sprite_modifiers::SpriteModifiers::read(
            root,
            atlas.sprites.keys(),
        ));
        Ok(atlas)
    }
    /// Empty slots written at run time: map textures (game/blocks/maps/mod.rs), the
    /// minimap, a native mod's own image, downloaded skins, world and pack
    /// icons and the on-screen keyboard's text. Their pixels are already zero
    /// in the destination atlas, so keep the source buffers empty and avoid
    /// duplicating the atlas-sized allocation during packing.
    fn slots(images: &mut Vec<PackedImage>, trim: (u32, u32), mod_image: bool) {
        for i in 0..MAP_SLOTS {
            let name = map_slot_sprite(i).unwrap_or_default();
            images.push((name.into(), 128, 128, Vec::new()));
        }
        // The minimap extra's image (game/interface/extras.rs).
        images.push((
            MINIMAP_SPRITE.into(),
            crate::minimap::SIZE as u32,
            crate::minimap::SIZE as u32,
            Vec::new(),
        ));
        // A mod's own image (`mod_image`), only when a client mod is loaded.
        if mod_image {
            images.push((
                MOD_IMAGE_SPRITE.into(),
                MOD_IMAGE_SIZE,
                MOD_IMAGE_SIZE,
                Vec::new(),
            ));
        }
        // Downloaded skins (game/interface/scoreboard/mod.rs).
        for i in 0..SKIN_SLOTS {
            images.push((format!("horizon/skin{i}"), 64, 64, Vec::new()));
        }
        for i in 0..TRIM_SLOTS {
            images.push((format!("horizon/trim{i}"), trim.0, trim.1, Vec::new()));
        }
        for i in 0..WORLD_ICON_SLOTS {
            images.push((format!("horizon/world-icon{i}"), 64, 64, Vec::new()));
        }
        for i in 0..PACK_ICON_SLOTS {
            images.push((
                format!("horizon/pack-icon{i}"),
                PACK_ICON_SIZE,
                PACK_ICON_SIZE,
                Vec::new(),
            ));
        }
        // The on-screen keyboard's text and corner masks (ui_theme), rasterized at run time.
        images.push(("horizon/ui-text".into(), 2048, 1024, Vec::new()));
    }
    /// Where skin slot `slot` is: one of `SKIN_SLOTS`, then the quarters of the map slots,
    /// from the last one down, as maps take the first ones.
    pub fn skin_slot(&self, slot: usize) -> Option<Rect> {
        let Some(lent) = slot.checked_sub(SKIN_SLOTS) else {
            return self.sprites.get(&format!("horizon/skin{slot}")).copied();
        };
        let map = MAP_SLOTS.checked_sub(1 + lent / SKINS_PER_MAP_SLOT)?;
        let map = self.sprites.get(map_slot_sprite(map)?)?;
        let (w, h) = ((map.u1 - map.u0) / 2.0, (map.v1 - map.v0) / 2.0);
        let (u, v) = (
            map.u0 + w * (lent % 2) as f32,
            map.v0 + h * (lent / 2 % 2) as f32,
        );
        // Sprites keep a texel between them, these four touch: a 64th of a texel off each
        // side, so that rounding never samples the skin next door.
        let inset = |texels: u32| 1.0 / 64.0 / texels as f32;
        let (du, dv) = (inset(self.width), inset(self.height));
        Some(Rect {
            u0: u + du,
            v0: v + dv,
            u1: u + w - du,
            v1: v + h - dv,
            w: 64,
            h: 64,
        })
    }
    /// Only the font's metrics, for a game that draws nothing (the
    /// integrated or dedicated server): text measures as with the full atlas,
    /// without packing textures or rasterizing glyphs.
    pub fn fonts(root: &ResourceSource) -> Result<Self> {
        let white = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1,
            h: 1,
        };
        Ok(Self {
            pictures: Default::default(),
            revision: Self::next_revision(),
            pixels: Vec::new(),
            packed: None,
            material_maps: Default::default(),
            weather_streaks: Default::default(),
            galactic_widths: [0; 128],
            width: 1,
            height: 1,
            sprites: HashMap::new(),
            gui_sprites: HashMap::new(),
            pack_sprite_atlas: None,
            at_scale_one: HashMap::new(),
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            translucent: HashSet::new(),
            flags: HashMap::new(),
            sprite_animations: Vec::new(),
            font: crate::font::Font::metrics(root),
            glint: (Vec::new(), 1, 1),
            glint_armor: (Vec::new(), 1, 1),
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures: Default::default(),
            emissive: Arc::default(),
            blinks: Default::default(),
            white,
            dynamic_sprites: HashMap::new(),
            edition_palette: None,
        })
    }
    /// The boot screen's atlas, before any pack loads: the theme's run-time
    /// glyphs (`horizon/ui-text`), a white sprite and the glyph rows over
    /// transparent black. Nothing from a pack: the boot screen draws with
    /// the theme's bundled faces, so the font here has no sheets to read.
    pub fn boot() -> Self {
        let (width, height) = (1024, 1024);
        let text_rows = 512;
        let glyph_top = text_rows + 4;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        // The white sprite the fills and the font's underline pass sample.
        for row in 0..4 {
            let at = ((text_rows + row) * width * 4) as usize;
            pixels[at..at + 16].fill(255);
        }
        let rect = |u0: u32, v0: u32, u1: u32, v1: u32, w: u32, h: u32| Rect {
            u0: u0 as f32 / width as f32,
            v0: v0 as f32 / height as f32,
            u1: u1 as f32 / width as f32,
            v1: v1 as f32 / height as f32,
            w,
            h,
        };
        let mut sprites = HashMap::new();
        sprites.insert(
            "horizon/white".into(),
            rect(0, text_rows, 4, glyph_top, 4, 4),
        );
        sprites.insert(
            "horizon/ui-text".into(),
            rect(0, 0, width, text_rows, width, text_rows),
        );
        let white = sprites["horizon/white"];
        Self {
            pictures: Default::default(),
            revision: Self::next_revision(),
            font: crate::font::Font::load(
                &crate::resource_source::ResourceSource::default(),
                &sprites,
                &pixels,
                (width, height),
                (glyph_top, height - glyph_top),
                white,
            ),
            material_maps: Default::default(),
            weather_streaks: Default::default(),
            galactic_widths: galactic_widths(&sprites, &pixels, width, height),
            pixels,
            packed: None,
            width,
            height,
            sprites,
            gui_sprites: HashMap::new(),
            pack_sprite_atlas: None,
            at_scale_one: HashMap::new(),
            translucent: HashSet::new(),
            flags: HashMap::new(),
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            sprite_animations: Vec::new(),
            glint: (vec![0; 4], 1, 1),
            glint_armor: (vec![0; 4], 1, 1),
            white,
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            dynamic_sprites: HashMap::new(),
            edition_palette: None,
        }
    }
    /// Shelf placements of `images` (tallest first) in the narrowest atlas
    /// width from 4096 up that keeps the atlas, glyph rows included, within
    /// `max` texels a side; and the first row free for glyphs. High-resolution
    /// packs fill a 4096-wide atlas past what GPUs allow (Faithful 64x needs
    /// 32768 rows); vanilla's stitcher fails the reload when its atlases don't
    /// fit, and the packs are then turned off (`Minecraft.clearResourcePacksOnError`).
    /// A width where the plain shelves (each image after the last) leave too
    /// much unused is tried again with each image in the first shelf with
    /// room: a pack of thousands of mixed sizes (server packs with custom
    /// items) fits where the shelves' ragged ends would not.
    fn layout(
        images: &[PackedImage],
        pinned: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        // Identical images share one place: a modpack's thousands of textures repeat (a mod
        // copies vanilla's, recolours share a template, variants of a block differ in no
        // pixel). Only the sizes are laid out; each repeat gets its first copy's place, so
        // the repeats' sprites draw the same texels from the same rect.
        let (shells, first) = Self::deduplicated(images, pinned);
        let (width, placements, glyph_region) = Self::layout_unique(&shells, max)?;
        let placements = first.iter().map(|&i| placements[i]).collect();
        Ok((width, placements, glyph_region))
    }
    /// The images that are not repeats of an earlier one, as empty-pixel shells of their
    /// sizes (all a layout reads), and for each image the shell holding its place. Run-time
    /// slots (no pixels yet) and `pinned` sprites are never shared.
    fn deduplicated(
        images: &[PackedImage],
        pinned: &HashSet<String>,
    ) -> (Vec<PackedImage>, Vec<usize>) {
        use std::hash::Hasher;
        let mut shells: Vec<PackedImage> = Vec::new();
        let mut first = Vec::with_capacity(images.len());
        // (width, height, hash of the pixels) -> (shell, the image it stands for)
        let mut seen: HashMap<(u32, u32, u64), Vec<(usize, usize)>> = HashMap::new();
        for (at, (name, w, h, data)) in images.iter().enumerate() {
            let mut place = None;
            if !data.is_empty() && !pinned.contains(name) {
                let mut hasher = crate::fast_hash::FxHasher::default();
                hasher.write(data);
                let same = seen.entry((*w, *h, hasher.finish())).or_default();
                place = same
                    .iter()
                    .find(|(_, image)| images[*image].3 == *data)
                    .map(|(shell, _)| *shell);
                if place.is_none() {
                    same.push((shells.len(), at));
                }
            }
            first.push(place.unwrap_or_else(|| {
                shells.push((String::new(), *w, *h, Vec::new()));
                shells.len() - 1
            }));
        }
        (shells, first)
    }
    fn layout_unique(images: &[PackedImage], max: u32) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let mut width = 4096.min(max);
        loop {
            let wide_enough = images.iter().all(|i| i.1 < width);
            if wide_enough {
                // The skyline fills the room beside a tall image that a shelf leaves
                // empty (one 64x6400 animation strip made the tallest shelf 6400 rows
                // high for a single row of sprites, and a full pack's atlas 8192x15360
                // where 8192x9216 holds it), but some sets of sizes stack lower on
                // shelves: the shortest layout that fits, the skyline on a tie.
                let best = [
                    Self::skyline(images, width),
                    Self::shelves(images, width, false),
                    Self::shelves(images, width, true),
                ]
                .into_iter()
                .filter(|(_, glyph_region)| {
                    let rows = glyph_region + GLYPH_ROWS;
                    // `pack` rounds the height up to a multiple of `ROW_STEP`.
                    rows <= max && atlas_bytes(width, rows.next_multiple_of(ROW_STEP)).is_some()
                })
                .min_by_key(|&(_, glyph_region)| glyph_region);
                if let Some((placements, glyph_region)) = best {
                    return Ok((width, placements, glyph_region));
                }
            }
            if width >= max {
                let texels: u64 = images.iter().map(|i| u64::from(i.1) * u64::from(i.2)).sum();
                return Err(format!(
                    "the textures ({} images, {texels} texels) do not fit a {max}x{max} atlas of at most 1 GiB",
                    images.len()
                )
                .into());
            }
            width = (width * 2).min(max);
        }
    }
    /// Bottom-left skyline placement of `images` (in the order given, tallest first) at one
    /// width: each image goes where its top ends lowest (then leftmost) over the skyline of
    /// what is placed, with the same one texel of room right of and below it as a shelf
    /// leaves. The placements and the first row below everything, as [`Self::shelves`].
    fn skyline(images: &[PackedImage], width: u32) -> (Vec<(u32, u32)>, u32) {
        // Each segment of the skyline: its first column, the row below which it is filled, its width.
        struct Level {
            x: u32,
            y: u32,
            w: u32,
        }
        let mut sky = vec![Level {
            x: 0,
            y: 0,
            w: width,
        }];
        let mut placements = Vec::with_capacity(images.len());
        let mut bottom = 1;
        for (_, w, h, _) in images {
            let (rw, rh) = (w + 1, h + 1);
            // (the row the image would end at, its column, the segment it starts at)
            let mut best: Option<(u32, u32, usize)> = None;
            for i in 0..sky.len() {
                let x = sky[i].x;
                if x + rw > width {
                    break;
                }
                let (mut y, mut covered, mut j) = (0, 0, i);
                while covered < rw {
                    y = y.max(sky[j].y);
                    covered += sky[j].w;
                    j += 1;
                }
                if best.is_none_or(|(top, bx, _)| (y + rh, x) < (top, bx)) {
                    best = Some((y + rh, x, i));
                }
            }
            // The width was checked by the caller: some segment always takes the image.
            let (top, x, i) = best.unwrap_or((0, 0, 0));
            placements.push((x, top - rh));
            bottom = bottom.max(top);
            let end = x + rw;
            let mut j = i;
            while j < sky.len() && sky[j].x + sky[j].w <= end {
                j += 1;
            }
            if j < sky.len() && sky[j].x < end {
                let cut = end - sky[j].x;
                sky[j].x += cut;
                sky[j].w -= cut;
            }
            sky.splice(i..j, [Level { x, y: top, w: rw }]);
            if i + 1 < sky.len() && sky[i + 1].y == sky[i].y {
                sky[i].w += sky[i + 1].w;
                sky.remove(i + 1);
            }
            if i > 0 && sky[i - 1].y == sky[i].y {
                sky[i - 1].w += sky[i].w;
                sky.remove(i);
            }
        }
        (placements, bottom)
    }
    /// `layout`'s shelves at one width: the placements and the first row below
    /// them. `first_fit` puts an image in the first shelf that is tall enough
    /// and has room, instead of only the last one.
    fn shelves(images: &[PackedImage], width: u32, first_fit: bool) -> (Vec<(u32, u32)>, u32) {
        // Each shelf: its top row, its height (its first image's) and the next free column.
        let mut shelves: Vec<(u32, u32, u32)> = Vec::new();
        let mut placements = Vec::with_capacity(images.len());
        for (_, w, h, _) in images {
            let open = if first_fit {
                shelves.iter().position(|s| s.1 >= *h && s.2 + w < width)
            } else {
                shelves
                    .len()
                    .checked_sub(1)
                    .filter(|&i| shelves[i].1 >= *h && shelves[i].2 + w < width)
            };
            let i = open.unwrap_or_else(|| {
                let top = shelves.last().map_or(0, |s| s.0 + s.1 + 1);
                shelves.push((top, *h, 0));
                shelves.len() - 1
            });
            placements.push((shelves[i].2, shelves[i].0));
            shelves[i].2 += w + 1;
        }
        let glyph_region = shelves.last().map_or(1, |s| s.0 + s.1 + 1);
        (placements, glyph_region)
    }
    /// Pack the textures under these folders of `textures/`, and for the
    /// `full` atlas the generated sprites and the run-time slots too, within
    /// `atlas_limit_override` texels a side when one is given (a test's
    /// explicit limit), otherwise the GPU's texture limit, at most
    /// [`MAX_ATLAS_SIZE`]: the device is awaited only once the threaded
    /// decoding below is done, so decoding runs beside the GPU opening.
    fn pack(
        root: &ResourceSource,
        defaults: &ResourceSource,
        folders: &[&str],
        full: bool,
        mod_image: bool,
        atlas_limit_override: Option<u32>,
    ) -> Result<Self> {
        let textures = "assets/minecraft/textures";
        let mut files = Vec::new();
        for folder in folders {
            walk(root, &format!("{textures}/{folder}"), &mut files);
        }
        if folders.contains(&"font") {
            let mut seen: HashSet<String> = files.iter().cloned().collect();
            files.extend(
                bitmap_font_textures(root)
                    .into_iter()
                    .filter(|p| seen.insert(p.clone())),
            );
        }
        // Native and content resources may use any namespace in the resolved pack.
        for namespace in root
            .namespaces("assets")
            .into_iter()
            .filter(|namespace| namespace != "minecraft")
        {
            for folder in ["entity", "mob_effect", "particle", "gui", "painting"] {
                if ((folder == "entity" || folder == "mob_effect") && folders.contains(&folder))
                    || (folder == "particle" && folders.contains(&"particle"))
                    || (folder == "painting" && folders.contains(&"painting"))
                    || (folder == "gui" && full)
                {
                    walk(
                        root,
                        &format!("assets/{namespace}/textures/{folder}"),
                        &mut files,
                    );
                }
            }
        }
        files.retain(|p| !menu_pictures::menu_picture_only(p));
        // OptiFine random entity variants and custom entity models' textures, under the names
        // their scans give them (those outside `textures/` are `<ns>:optifine/...`). Every
        // extra base texture comes first, so a companion beside any of them pairs the same
        // way: a CEM texture's `_e` and `_blink` beside it, and its blink frames' own `_e`.
        let random_textures = if folders.contains(&"entity") {
            horizon_optifine::random_textures::RandomTextures::scan(root)
        } else {
            Default::default()
        };
        // The PNGs beside a `.jem` under `optifine/cem/` or `emf/cem/`: no `textures/` walk
        // reaches them, and a model's own texture is one the atlas has to pack.
        let cem_files: Vec<(String, String)> = if folders.contains(&"entity") {
            horizon_optifine::cem::files::texture_files(root)
        } else {
            Vec::new()
        };
        let extra_bases = || {
            random_textures.files().chain(
                cem_files
                    .iter()
                    .map(|(file, name)| (file.as_str(), name.as_str())),
            )
        };
        let mut blinks = if folders.contains(&"entity") {
            horizon_optifine::blink::Blinks::scan(root, &random_textures)
        } else {
            Default::default()
        };
        if folders.contains(&"entity") {
            blinks.pair_beside(root, extra_bases());
        }
        let emissive = std::sync::Arc::new(if folders.contains(&"entity") {
            let mut e = horizon_optifine::emissive::Emissive::scan(root, &random_textures);
            e.pair_beside(root, extra_bases().chain(blinks.files()));
            e
        } else {
            Default::default()
        });
        let mut named: HashMap<String, String> = HashMap::new();
        let extra = extra_bases().chain(emissive.files()).chain(blinks.files());
        for (file, name) in extra {
            named.insert(file.to_owned(), name.to_owned());
        }
        // A companion the scans paired budgets with the overlays, never as a model texture.
        let companions: HashSet<String> = emissive
            .files()
            .chain(blinks.files())
            .map(|(file, _)| file.to_owned())
            .collect();
        let cem_textures = cem_base_textures(&cem_files, &companions);
        // The layer `root` resolves over: `decode_one` reads a shadowed texture's
        // default size there, and the budget gate reads the same one.
        let shadow = if defaults.same_generation(root) {
            root.underlay()
        } else {
            Some(defaults)
        };
        if !named.is_empty() {
            // A pack's variants and model textures can't grow the shared atlas past what a GPU
            // takes: every one (those beside their texture too) counts, the random variants
            // before the model textures and both before overlays and blink frames, by name
            // within each; those past the budget stay out (their mobs wear the texture itself),
            // not the whole pack.
            let mut kept = budgeted(
                root,
                shadow,
                &named,
                named.keys(),
                &companions,
                &cem_textures,
                RANDOM_TEXELS,
            );
            // A dropped texture takes its companions with it, walked and named alike: nothing
            // would draw an overlay or a blink frame of a texture the atlas left out.
            let orphans = orphaned_companions(&named, &companions, &kept, &emissive.suffix);
            kept.retain(|p| !orphans.contains(p));
            if kept.len() < named.len() {
                log::warn!(
                    "{} entity textures left out of the atlas: too big, or past its budget",
                    named.len() - kept.len()
                );
            }
            files.retain(|p| (!named.contains_key(p) || kept.contains(p)) && !orphans.contains(p));
            // Those beside their texture are walked already.
            let walked: HashSet<&String> = files.iter().collect();
            let mut extra: Vec<String> = kept
                .iter()
                .filter(|p| !walked.contains(p))
                .cloned()
                .collect();
            extra.sort();
            files.extend(extra);
        }
        // A texture's LabPBR maps, as decoded (width, height, RGBA8), for shader packs.
        type Maps = [Option<(u32, u32, Vec<u8>)>; 2];
        let read_maps = full && crate::sprites::labpbr_maps();
        type Decoded = (
            PackedImage,
            Option<TextureFlags>,
            Option<(u32, u32)>,
            bool,
            Option<Box<Maps>>,
            bool,
        );
        let sprite_name = |path: &String| -> Option<String> {
            if let Some(name) = named.get(path) {
                return Some(name.clone());
            }
            let name = path.strip_suffix(".png")?;
            if let Some(relative) = name.strip_prefix("assets/minecraft/textures/") {
                Some(relative.to_owned())
            } else {
                let (namespace, relative) =
                    name.strip_prefix("assets/")?.split_once("/textures/")?;
                Some(format!("{namespace}:{relative}"))
            }
        };
        // Model textures are packed at any size, so size them all from their headers before
        // decoding: a pack with more than any atlas holds decodes its largest ones smaller.
        let model_sizes: Vec<_> = files
            .iter()
            .filter_map(|path| {
                let name = sprite_name(path).filter(|name| model_texture(name))?;
                // A map is held with its texture, so the two are sized as one.
                if is_companion_map(root, &name, read_maps) {
                    return None;
                }
                let mut sizes = vec![packed_size(root, path)?.0];
                if read_maps && let Some(stem) = path.strip_suffix(".png") {
                    let maps = ["_n", "_s"].map(|s| png_size(root, &format!("{stem}{s}.png")));
                    sizes.extend(maps.into_iter().flatten());
                }
                Some((path.clone(), name, sizes))
            })
            .collect();
        let smaller = decode_sizes(&model_sizes, MAX_ATLAS_TEXELS);
        let decode_one = |path: &String| -> Option<Decoded> {
            let name = sprite_name(path)?;
            // How often this file's image and its maps are halved.
            let planned = smaller.get(path).copied();
            // LabPBR's maps beside a texture are the world's (sprites.rs), not images to draw.
            // Only while they are read: otherwise the names are ordinary images.
            if is_companion_map(root, &name, read_maps) {
                return None;
            }
            // A texture the pack cannot decode keeps the default it shadows: the
            // player skin whose file fails keeps the first-person arm drawable
            // (#15523), as vanilla draws the default skin there. The default is the
            // same resource read from `defaults`, and an mcmeta comes with whichever
            // source the image came from. A caller that layers packs over the game's
            // own resources passes the resolved overlay as its own `defaults`, as both
            // production call sites do: the default is then the layer that overlay was
            // resolved over (`ResourceSource::underlay`), not the broken file again.
            let gui = is_gui_sprite(&name);
            let decode = |source: &ResourceSource, path: &str| -> Result<_> {
                let image = decode_resource(source, path)?;
                let mcmeta = source.read_to_string(&format!("{path}.mcmeta")).ok();
                let animation = animation_of(mcmeta.as_deref());
                // A still sprite keeps its whole image, whatever its folder or shape.
                let frames = animation.is_some();
                let (w, h, pixels) = if frames {
                    first_frame(image, animation.as_ref())
                } else {
                    image
                };
                let flags = mcmeta.as_deref().and_then(TextureFlags::from_mcmeta);
                if gui && !gui_sprite_fits_atlas(w, h, flags.as_ref().is_some_and(|f| f.blur)) {
                    return Err(format!("{w}x{h} cannot fit the shared atlas").into());
                }
                Ok(((w, h, pixels), flags, frames, animation.is_some()))
            };
            let (source, path, decoded, defaulted) = match decode(root, path) {
                Ok(decoded) => (root, path.clone(), decoded, false),
                Err(e) => {
                    let shadowed = crate::atlas_sources::texture_resource(&name, "textures");
                    match shadow
                        .and_then(|source| decode(source, &shadowed).ok().map(|d| (source, d)))
                    {
                        Some((source, decoded)) => {
                            log::warn!("GUI texture {path}: {e}; used the default's {name}");
                            (source, shadowed, decoded, true)
                        }
                        None => {
                            log::warn!("skipped GUI texture {path}: {e}");
                            return None;
                        }
                    }
                }
            };
            let ((w, h, pixels), flags, frames, animated) = decoded;
            // The default texture's size, when a pack's differs from it. A sprite
            // that fell back to the default is at that size already: the broken
            // file's header must not give it another one. Read the layer the
            // pack resolved over (`shadow`, as the decode fallback does): the
            // callers pass the resolved overlay itself as `defaults`, so
            // `defaults` would answer a replaced texture with the pack's own
            // file and a hi-res pack would draw its pixel size everywhere.
            let gui_size = png_size(
                if defaulted {
                    source
                } else {
                    shadow.unwrap_or(defaults)
                },
                &crate::atlas_sources::texture_resource(&name, "textures"),
            )
            .map(|(dw, dh)| {
                let side = dw.min(dh);
                if frames { (side, side) } else { (dw, dh) }
            })
            .filter(|&size| size != (w, h));
            // Vanilla particle atlases accept sprites of any size.
            let particle = name.starts_with("particle/") || name.contains(":particle/");
            let (gw, gh) = if particle {
                (0, 0)
            } else {
                gui_size.unwrap_or((w, h))
            };
            let maps = read_maps
                .then(|| {
                    let stem = path.strip_suffix(".png")?;
                    let maps: Maps = ["_n", "_s"]
                        .map(|suffix| decode_resource(root, &format!("{stem}{suffix}.png")).ok());
                    maps.iter().any(Option::is_some).then(|| Box::new(maps))
                })
                .flatten();
            let font = name.starts_with("font/") && gw <= MAX_PACKED_WIDTH;
            let admitted = gui || font || model_texture(&name) || fits_packed(gw, gh);
            // Shrink to the planned size, keeping the logical one and the maps in step.
            let (mut w, mut h, mut pixels, mut gui_size, mut maps) = (w, h, pixels, gui_size, maps);
            if let Some(times) = planned {
                for map in maps.iter_mut().flat_map(|m| m.iter_mut()).flatten() {
                    let (mw, mh) = halved_times((map.0, map.1), times);
                    *map = (mw, mh, scaled(&map.2, (map.0, map.1), (mw, mh)));
                }
            }
            if let Some(times) = planned.filter(|_| !defaulted) {
                let (nw, nh) = halved_times((w, h), times);
                gui_size = gui_size.or(Some((w, h)));
                pixels = scaled(&pixels, (w, h), (nw, nh));
                (w, h) = (nw, nh);
            }
            admitted.then_some((
                (name, w, h, pixels),
                flags,
                gui_size,
                animated,
                maps,
                gui && defaulted,
            ))
        };
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
        // The ones to shrink are decoded one at a time, so their full sizes are never all held.
        let (large, others): (Vec<_>, Vec<_>) = files
            .into_iter()
            .partition(|path| smaller.contains_key(path));
        let chunk = others.len().div_ceil(threads).max(1);
        let mut decoded: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = others
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || part.iter().filter_map(decode_one).collect::<Vec<_>>())
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        decoded.extend(large.iter().filter_map(decode_one));
        let mut flags = HashMap::new();
        let mut gui_sizes = HashMap::new();
        let mut animated: Vec<String> = Vec::new();
        let mut animated_sources: HashMap<String, String> = HashMap::new();
        let mut images: Vec<PackedImage> = Vec::with_capacity(decoded.len());
        let mut maps: HashMap<String, Box<Maps>> = HashMap::new();
        let mut default_gui_animations = HashSet::new();
        for (image, image_flags, gui_size, is_animated, image_maps, default_gui) in decoded {
            if let Some(m) = image_maps {
                maps.insert(image.0.clone(), m);
            }
            if let Some(f) = image_flags {
                flags.insert(image.0.clone(), f);
            }
            if let Some(size) = gui_size {
                gui_sizes.insert(image.0.clone(), size);
            }
            if is_animated {
                if default_gui {
                    default_gui_animations.insert(image.0.clone());
                }
                animated.push(image.0.clone());
            }
            images.push(image);
        }
        let mut cit_names = HashSet::new();
        let mut gui_sprite_keys = HashMap::new();
        if full {
            let more = gui_sprite::atlas_sprites(root, &images, true);
            images.extend(more.images);
            animated.extend(more.animated);
            animated_sources = more.animated_sources;
            gui_sprite_keys = more.gui_sprites;
            // A generated sprite keeps the generation the pack resolved over as
            // its logical size, as a walked file's gui_size does: the pack's
            // own hi-res source (a paletted permutation's palette, a renamed
            // texture) is no logical size. The defaults' own generation names
            // every sprite they generate; a sprite only the pack generates
            // keeps its own size.
            let generation = if defaults.same_generation(root) {
                root.underlay()
            } else {
                Some(defaults)
            };
            if let Some(generation) = generation {
                let default_generated = gui_sprite::atlas_sprites(generation, &[], false);
                for (name, w, h, _) in default_generated.images {
                    gui_sizes.entry(name).or_insert((w, h));
                }
            }
            for (image, image_flags, is_animated) in cit_sprites(root, &images) {
                cit_names.insert(image.0.clone());
                if let Some(f) = image_flags {
                    flags.insert(image.0.clone(), f);
                }
                if is_animated {
                    animated.push(image.0.clone());
                }
                images.push(image);
            }
        }
        // The title screen's "JAVA EDITION" banner reads "RUST EDITION".
        // Without horizon-extras the original static banner is retained; with it, the
        // live overlay is also disabled when a pack claims LIVE_SPRITE.
        let extras_enabled =
            crate::options_ui::HORIZON_EXTRAS.load(std::sync::atomic::Ordering::Relaxed);
        let live_edition = extras_enabled
            && !images
                .iter()
                .any(|i| i.0 == crate::title_edition::LIVE_SPRITE);
        let edition_palette = if extras_enabled
            && let Some(edition) = images
                .iter_mut()
                .find(|i| i.0 == crate::title_edition::SPRITE)
            && let Some((pixels, palette)) =
                crate::title_edition::rust_edition_with_palette(edition.1, edition.2, &edition.3)
        {
            edition.3 = pixels;
            live_edition.then_some(palette)
        } else {
            None
        };
        if edition_palette.is_some() {
            images.push((
                crate::title_edition::LIVE_SPRITE.into(),
                crate::title_edition::LIVE_WIDTH as u32,
                crate::title_edition::LIVE_HEIGHT as u32,
                Vec::new(),
            ));
        }
        images.push(("horizon/white".into(), 4, 4, vec![255; 64]));
        // The controller's art, unless a pack brought its own (walked above, as a mod's GUI
        // textures are).
        for image in crate::pad_glyph::images().chain(crate::mark_sprite::image()) {
            if !images.iter().any(|i| i.0 == image.0) {
                images.push(image);
            }
        }
        // The controller art filtered to the size a view at GUI scale 1 draws it (the
        // sprite a pack replaces included): the packed art is twice that, and nearest
        // sampling halves it at scale 1, dropping the thin strokes of a pack's art.
        let (scale_one, scale_one_names) = crate::pad_glyph::scale_one_images(&images, &animated);
        images.extend(scale_one);
        if full {
            // Official Recipes artwork from Just Enough Items, under MIT.
            for (name, png) in crate::jei_sprites::SPRITES {
                let (width, height, rgba) = decode_bytes(png)?;
                images.push((format!("horizon/jei/{name}"), width, height, rgba));
            }
            Self::slots(&mut images, crate::trims::slot_size(root), mod_image);
            images.push((MISSING_SPRITE.into(), 16, 16, missing_image()));
        }
        // Blurred sprites are sampled linearly in the atlas (screen.wgsl): a
        // border wrapped from their own edges keeps the filter off their
        // neighbours, as repeat addressing of their own texture would.
        let mut bordered = std::collections::HashSet::new();
        for image in &mut images {
            if flags.get(&image.0).is_some_and(|f: &TextureFlags| f.blur) {
                *image = wrap_border(image);
                bordered.insert(image.0.clone());
            }
        }
        if full {
            let (width, height, rgba) =
                decode_bytes(include_bytes!("jei_recipes/config_button.png"))?;
            images.push(("horizon/recipes/settings".to_owned(), width, height, rgba));
        }
        images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        // Only now, once the threaded decoding above is done, wait for the
        // device (as block-texture planning does), so the atlas is laid out
        // for the GPU it will be uploaded to without serializing decoding
        // behind the GPU opening. An explicit limit (a test's) needs no wait.
        let atlas_limit = atlas_limit_override.unwrap_or_else(|| {
            crate::gfx::await_adapter();
            atlas_limit()
        });
        // Sprites written after packing (animations) or read by place with something of their
        // own (material maps, a sampler from `blur` or `clamp`) never share one.
        let sampled = flags.iter().filter(|(_, f)| **f != TextureFlags::default());
        let pinned: HashSet<String> = (animated.iter().chain(maps.keys()))
            .chain(sampled.map(|(name, _)| name))
            .cloned()
            .collect();
        let (width, placements, glyph_region) = Self::layout_shrinking_largest(
            &mut images,
            &mut animated,
            &mut gui_sizes,
            &cit_names,
            |images| reducible_model_sprites(root, images, &bordered),
            &pinned,
            atlas_limit,
        )
        .or_else(|error| -> Result<_> {
            let (keep, bitmap_fonts) = full_size_sprites(root, &images, &bordered);
            let capped = Self::layout_capping_mod_textures(
                &mut images,
                &mut gui_sizes,
                &keep,
                &mod_namespaces(),
                &pinned,
                atlas_limit,
            );
            if let Ok(layout) = capped {
                log::warn!(
                    "reduced the resolution of mods' HUD textures to keep the resource packs: {error}"
                );
                return Ok(layout);
            }
            if let Ok(layout) =
                Self::layout_reducing_hires(&mut images, &gui_sizes, &pinned, atlas_limit)
            {
                log::warn!(
                    "reduced the pack's high-resolution sprites toward their logical sizes to keep the resource pack: {error}"
                );
                return Ok(layout);
            }
            let layout = Self::layout_halving(
                &mut images,
                &mut gui_sizes,
                &bordered,
                &keep,
                &bitmap_fonts,
                &pinned,
                atlas_limit,
            )?;
            log::warn!(
                "halved the larger HUD sprites to fit a {atlas_limit}x{atlas_limit} atlas and keep the resource pack: {error}"
            );
            Ok(layout)
        })?;
        let places: HashSet<&(u32, u32)> = placements.iter().collect();
        log::info!(
            "Horizon: HUD atlas packing: {} images in {} places ({} repeats share one)",
            images.len(),
            places.len(),
            images.len() - places.len()
        );
        // Not a power of two: the default resources need 4776 rows, so 4864, not 8192.
        let height = (glyph_region + GLYPH_ROWS).next_multiple_of(ROW_STEP);
        let bytes = atlas_bytes(width, height)
            .ok_or_else(|| format!("a {width}x{height} atlas is past the 1 GiB limit"))?;
        let mut pixels = vec![0u8; bytes];
        let mut sprites = HashMap::new();
        let mut at_scale_one = HashMap::new();
        let mut translucent = HashSet::new();
        for ((name, w, h, data), (px, py)) in images.iter().zip(placements) {
            if data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] != 0 && p[3] != 255)
            {
                translucent.insert(name.clone());
            }
            if !data.is_empty() {
                for row in 0..*h {
                    let src = &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize];
                    let dst = (((py + row) * width + px) * 4) as usize;
                    pixels[dst..dst + (w * 4) as usize].copy_from_slice(src);
                }
            }
            let b = u32::from(bordered.contains(name));
            let (px, py, w, h) = (px + b, py + b, w - 2 * b, h - 2 * b);
            // A sprite's logical size is its rect's: the region the UVs cover,
            // past the wrapped border, whatever the default named.
            let (gw, gh) = gui_sizes.get(name).copied().unwrap_or((w, h));
            let rect = Rect {
                u0: px as f32 / width as f32,
                v0: py as f32 / height as f32,
                u1: (px + w) as f32 / width as f32,
                v1: (py + h) as f32 / height as f32,
                w: gw,
                h: gh,
            };
            // The scale-1 copy is kept apart from `sprites`: only the glyph that draws
            // it looks it up, and nothing else may take it for a texture of its own.
            match scale_one_names.get(name) {
                Some(base) => at_scale_one.insert(base.clone(), rect),
                None => sprites.insert(name.clone(), rect),
            };
        }
        // Every animated sprite animates: the packed strip is the raw first
        // frame, while the mcmeta's frame list may start anywhere, so each
        // animation's frame(0) overwrites its atlas rect before drawing.
        let mut loaded = crate::sprites::Sprites::new(root.clone());
        let mut default_sprites = None;
        let mut sprite_animations = Vec::new();
        animated.sort();
        for name in animated {
            let Some(rect) = sprites.get(&name).copied() else {
                continue;
            };
            // Another namespace's sprite is named with it (`lobby:item/...`).
            let source_name = animated_sources
                .get(&name)
                .map_or(name.as_str(), String::as_str);
            let id = if source_name.contains(':') {
                source_name.to_owned()
            } else {
                format!("minecraft:{source_name}")
            };
            let loader = if default_gui_animations.contains(&name) {
                let Some(shadow) = shadow else { continue };
                default_sprites.get_or_insert_with(|| crate::sprites::Sprites::new(shadow.clone()))
            } else {
                &mut loaded
            };
            let Ok(layer) = loader.insert(&id) else {
                continue;
            };
            let Some(animation) = loader.animations.iter().find(|a| a.layer == layer).cloned()
            else {
                continue;
            };
            let (tw, th) = rect.texels((width, height));
            let image = animation.resized_pixels(animation.frame(0), tw, th);
            let x = (rect.u0 * width as f32).round() as usize;
            let y = (rect.v0 * height as f32).round() as usize;
            let row_bytes = tw as usize * 4;
            for row in 0..th as usize {
                let dst = ((y + row) * width as usize + x) * 4;
                let src = row * row_bytes;
                pixels[dst..dst + row_bytes].copy_from_slice(&image[src..src + row_bytes]);
            }
            sprite_animations.push((rect, animation));
        }
        // Each mapped texture's maps at its size in the atlas, paged.
        let material_maps = if maps.is_empty() {
            Default::default()
        } else {
            let mapped: Vec<crate::paged_maps::SpriteMaps> = maps
                .iter()
                .filter_map(|(name, m)| {
                    let rect = sprites.get(name)?;
                    let (tw, th) = rect.texels((width, height));
                    let x = (rect.u0 * width as f32).round() as u32;
                    let y = (rect.v0 * height as f32).round() as u32;
                    Some(crate::paged_maps::SpriteMaps {
                        rect: [x, y, tw, th],
                        maps: m.each_ref().map(|map| {
                            let (mw, mh, pixels) = map.as_ref()?;
                            crate::paged_maps::fit(pixels, (*mw, *mh), (tw, th))
                        }),
                    })
                })
                .collect();
            crate::paged_maps::build((width, height), &mapped, atlas_limit)
        };
        let white = sprites["horizon/white"];
        let glint = Self::glint_texture(root, defaults, "enchanted_glint_item");
        let glint_armor = Self::glint_texture(root, defaults, "enchanted_glint_armor");
        let font = crate::font::Font::load_over(
            root,
            defaults,
            &sprites,
            &pixels,
            (width, height),
            (glyph_region, height - glyph_region),
            white,
        );
        let gui_sprites: HashMap<String, Option<Rect>> = gui_sprite_keys
            .into_iter()
            .map(|(gui_id, packed_key)| {
                (
                    gui_id,
                    packed_key.and_then(|key| sprites.get(&key).copied()),
                )
            })
            .collect();
        Ok(Self {
            pictures: std::sync::Mutex::new(pictures::Cache::new(root, defaults)),
            revision: Self::next_revision(),
            material_maps: std::sync::Arc::new(material_maps),
            weather_streaks: crate::weather::atlas_streaks(
                &pixels,
                (width, height),
                |name| sprites.get(name).copied(),
                |r| (sprite_animations.iter()).any(|(a, _)| [a.u0, a.v0] == [r.u0, r.v0]),
            ),
            galactic_widths: galactic_widths(&sprites, &pixels, width, height),
            pixels,
            packed: None,
            width,
            height,
            sprites,
            gui_sprites,
            pack_sprite_atlas: None,
            at_scale_one,
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            translucent,
            flags,
            sprite_animations,
            glint,
            glint_armor,
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures,
            emissive,
            blinks,
            font,
            white,
            dynamic_sprites: HashMap::new(),
            edition_palette,
        })
    }
    /// `misc/<name>.png` on its own, or a transparent texel if the resource
    /// pack lacks it.
    fn glint_texture(
        root: &ResourceSource,
        defaults: &ResourceSource,
        name: &str,
    ) -> (Vec<u8>, u32, u32) {
        let relative = format!("assets/minecraft/textures/misc/{name}.png");
        let source = if root.contains(&relative) {
            root
        } else {
            defaults
        };
        decode_resource(source, &relative)
            .map_or((vec![0; 4], 1, 1), |(w, h, pixels)| (pixels, w, h))
    }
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

/// `BakedSheetGlyph.buildEffect`: a line or a background starts at its bottom left corner, a
/// character at its top left one. A pack's shader sees it in `gl_VertexIndex` and in the UV.
fn stamp_text_effect(vertices: &mut [HudVertex], effect: crate::font::PageGlyph) {
    let r = effect.glyph.rect.unwrap();
    let uv = [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]];
    for quad in vertices.as_chunks_mut::<6>().0 {
        // `HudBatch::quad` goes round from the top left.
        let corners = [quad[5], quad[0], quad[1], quad[2]];
        for (v, i) in quad.iter_mut().zip([0, 1, 2, 0, 2, 3]) {
            *v = corners[i];
            v.glint_uv = uv[i];
            v.set_font_page(effect.page);
        }
    }
}
/// Sutherland-Hodgman against one half plane, interpolating every attribute.
fn clip_polygon(poly: &[HudVertex], axis: usize, limit: f32, keep_below: bool) -> Vec<HudVertex> {
    let inside = |v: &HudVertex| {
        if keep_below {
            v.pos[axis] < limit
        } else {
            v.pos[axis] >= limit
        }
    };
    let lerp = |a: &HudVertex, b: &HudVertex, t: f32| {
        let mix = |p: f32, q: f32| p + (q - p) * t;
        let mut v = *a;
        v.pos = [mix(a.pos[0], b.pos[0]), mix(a.pos[1], b.pos[1])];
        v.uv = [mix(a.uv[0], b.uv[0]), mix(a.uv[1], b.uv[1])];
        v.depth = mix(a.depth, b.depth);
        // A shaded shape (a gradient, `hud_kit::shapes`) keeps its colours across the cut.
        v.color = crate::hud_kit::shapes::mix_colour(a.color, b.color, t);
        v.glint_uv = [
            mix(a.glint_uv[0], b.glint_uv[0]),
            mix(a.glint_uv[1], b.glint_uv[1]),
        ];
        v.pos[axis] = limit;
        v
    };
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
        let (ia, ib) = (inside(a), inside(b));
        if ia {
            out.push(*a);
        }
        if ia != ib {
            let t = (limit - a.pos[axis]) / (b.pos[axis] - a.pos[axis]);
            out.push(lerp(a, b, t));
        }
    }
    out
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
    /// (`ZERO, ONE_MINUS_SRC_COLOR`).
    Vignette,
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

/// `GuiRenderState.findAppropriateNode`: a wholly scissored rectangle is not extracted.
fn intersects_scissor(q: &[HudVertex; 6], [x0, y0, x1, y1]: [f32; 4]) -> bool {
    let mut lo = q[0].pos;
    let mut hi = lo;
    for v in [&q[1], &q[2], &q[5]] {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(v.pos[axis]);
            hi[axis] = hi[axis].max(v.pos[axis]);
        }
    }
    lo[0].max(x0) < hi[0].min(x1) && lo[1].max(y0) < hi[1].min(y1)
}
/// What [`HudBatch::clip_since`] keeps of quad `q` inside `x0, y0, x1, y1`, appended to `out`.
fn clip_quad(q: [HudVertex; 6], [x0, y0, x1, y1]: [f32; 4], out: &mut Vec<HudVertex>) {
    // A quad wholly inside keeps all of itself. One wholly outside keeps nothing. Only a quad
    // across an edge is cut below.
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for v in &q {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(v.pos[axis]);
            hi[axis] = hi[axis].max(v.pos[axis]);
        }
    }
    if lo[0] >= x0 && hi[0] <= x1 && lo[1] >= y0 && hi[1] <= y1 {
        out.extend_from_slice(&q);
        return;
    }
    if hi[0] <= x0 || lo[0] >= x1 || hi[1] <= y0 || lo[1] >= y1 {
        return;
    }
    let corners = [q[0], q[1], q[2], q[5]];
    let (mut x_lo, mut x_hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut y_lo, mut y_hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for v in &corners {
        x_lo = x_lo.min(v.pos[0]);
        x_hi = x_hi.max(v.pos[0]);
        y_lo = y_lo.min(v.pos[1]);
        y_hi = y_hi.max(v.pos[1]);
    }
    let find = |x: f32, y: f32| corners.iter().find(|v| v.pos == [x, y]).copied();
    let rect = (
        find(x_lo, y_lo),
        find(x_hi, y_lo),
        find(x_hi, y_hi),
        find(x_lo, y_hi),
    );
    let rect = match rect {
        (Some(tl), Some(tr), Some(br), Some(bl))
            if (0..2).all(|i| ((tl.uv[i] + br.uv[i]) - (tr.uv[i] + bl.uv[i])).abs() <= 1e-5) =>
        {
            Some((tl, tr, br, bl))
        }
        _ => None,
    };
    let Some((tl, tr, br, bl)) = rect else {
        for tri in [[q[0], q[1], q[2]], [q[3], q[4], q[5]]] {
            let area = (tri[1].pos[0] - tri[0].pos[0]) * (tri[2].pos[1] - tri[0].pos[1])
                - (tri[2].pos[0] - tri[0].pos[0]) * (tri[1].pos[1] - tri[0].pos[1]);
            if area == 0.0 {
                continue;
            }
            let mut poly = tri.to_vec();
            for (axis, limit, keep_below) in
                [(0, x0, false), (0, x1, true), (1, y0, false), (1, y1, true)]
            {
                poly = clip_polygon(&poly, axis, limit, keep_below);
            }
            for i in 1..poly.len().saturating_sub(1) {
                let (a, b, c) = (poly[0], poly[i], poly[i + 1]);
                out.extend_from_slice(&[a, b, c, a, c, c]);
            }
        }
        return;
    };
    let (cx0, cy0) = (x_lo.max(x0), y_lo.max(y0));
    let (cx1, cy1) = (x_hi.min(x1), y_hi.min(y1));
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let t = |p: f32, lo: f32, hi: f32| if hi == lo { 0.0 } else { (p - lo) / (hi - lo) };
    let corner = |x, y| {
        clip_corner::clip_corner(
            [tl, tr, br, bl],
            [x, y],
            [t(x, x_lo, x_hi), t(y, y_lo, y_hi)],
        )
    };
    let c = [
        corner(cx0, cy0),
        corner(cx1, cy0),
        corner(cx1, cy1),
        corner(cx0, cy1),
    ];
    out.extend([0, 1, 2, 0, 2, 3].map(|i| c[i]));
}

impl HudBatch {
    /// Window.calculateScale: the largest scale keeping >= 320x240 GUI pixels,
    /// capped by the GUI Scale option (0 = auto).
    pub fn new(window: [u32; 2], inputs: GuiScale) -> Self {
        let gui =
            horizon_client_input::window::GuiSize::new(window, inputs.requested, inputs.unicode);
        Self::with_gui_size(gui)
    }
    /// An offscreen or test batch, independent of the active view's settings.
    pub fn scratch(window: [u32; 2]) -> Self {
        Self::with_gui_size(horizon_client_input::window::GuiSize::new(window, 0, false))
    }
    fn with_gui_size(gui: horizon_client_input::window::GuiSize) -> Self {
        Self {
            placement: None,
            pictures: Vec::new(),
            vertices: Vec::new(),
            scale: gui.scale as f32,
            width: gui.size[0] as f32,
            height: gui.size[1] as f32,
            patches: Vec::new(),
            blends: Vec::new(),
            next_scene_pass: 0,
            end_portal: EndPortalFill::default(),
            glint_alpha: 0.75,
            glint_colour: 0,
            game_time: 0.0,
            text_blocks: Vec::new(),
            item_pictures: Vec::new(),
            blur_at: 0,
            inline_profiles: Vec::new(),
            stock_hotbar_origin: None,
            dynamic_commands: Vec::new(),
            dynamic_store: None,
        }
    }
    /// Clear all geometry and per-frame state for reuse with `window` and `inputs`,
    /// retaining the backing allocations of its buffers.
    pub fn reset(&mut self, window: [u32; 2], inputs: GuiScale) {
        let gui =
            horizon_client_input::window::GuiSize::new(window, inputs.requested, inputs.unicode);
        self.reset_with_gui_size(gui);
    }
    /// Clear all geometry and per-frame state for reuse with `gui`, retaining buffer capacity.
    pub fn reset_with_gui_size(&mut self, gui: horizon_client_input::window::GuiSize) {
        self.pictures.clear();
        self.vertices.clear();
        self.scale = gui.scale as f32;
        self.width = gui.size[0] as f32;
        self.height = gui.size[1] as f32;
        self.patches.clear();
        self.blends.clear();
        self.next_scene_pass = 0;
        self.end_portal = EndPortalFill::default();
        self.glint_alpha = 0.75;
        self.glint_colour = 0;
        self.game_time = 0.0;
        self.text_blocks.clear();
        self.item_pictures.clear();
        self.blur_at = 0;
        self.inline_profiles.clear();
        self.stock_hotbar_origin = None;
        self.dynamic_commands.clear();
        self.dynamic_store = None;
    }
    /// Appends `other`'s geometry after this batch's: its vertex ranges are rebased, and its
    /// scene passes take identities after this batch's own, so two scenes that happen to be
    /// pass 0 in both batches stay apart.
    pub fn append(&mut self, other: &mut HudBatch) {
        let base = self.vertices.len() as u32;
        let pass = self.next_scene_pass;
        let mut passes = other.next_scene_pass;
        for (range, blend) in &mut other.blends {
            range.start += base;
            range.end += base;
            if let Blend::DepthScene { pass: at, .. } = blend {
                passes = passes.max(*at + 1);
                *at += pass;
            }
        }
        self.next_scene_pass = pass + passes;
        self.blends.append(&mut other.blends);
        self.vertices.append(&mut other.vertices);
        self.patches.append(&mut other.patches);
        self.pictures.append(&mut other.pictures);
        self.item_pictures.append(&mut other.item_pictures);
        self.inline_profiles.append(&mut other.inline_profiles);
    }
    /// Takes back the geometry in `vertices`: what follows moves down, with its blends.
    pub fn remove(&mut self, vertices: std::ops::Range<usize>) {
        let (start, end) = (vertices.start as u32, vertices.end as u32);
        let moved = |at: u32| at.min(start) + at.saturating_sub(end);
        self.blends.retain_mut(|(range, _)| {
            *range = moved(range.start)..moved(range.end);
            range.start < range.end
        });
        self.blur_at = moved(self.blur_at);
        self.vertices.drain(vertices);
    }
    /// Draw the vertices added since `start` with the inverting blend.
    pub fn invert_since(&mut self, start: usize) {
        self.blend_since(start, Blend::Invert);
    }
    /// Draw the vertices added since `start` with `blend`.
    pub fn blend_since(&mut self, start: usize, blend: Blend) {
        self.blend_range(start as u32..self.vertices.len() as u32, blend);
    }
    fn blend_range(&mut self, range: std::ops::Range<u32>, blend: Blend) {
        if range.is_empty() || blend == Blend::Alpha {
            return;
        }
        match self.blends.last_mut() {
            Some((last, b))
                if last.end == range.start && *b == blend && !matches!(blend, Blend::Region(_)) =>
            {
                last.end = range.end
            }
            _ => self.blends.push((range, blend)),
        }
    }
    /// The blend runs of the vertices added since `start`, counted from it: with those vertices,
    /// what [`Self::replay`] needs to draw them again in a later frame.
    pub fn blends_since(
        &self,
        start: usize,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, Blend)> + '_ {
        let start = start as u32;
        self.blends
            .iter()
            .filter(move |(run, _)| run.end > start)
            .map(move |(run, blend)| (run.start.max(start) - start..run.end - start, *blend))
    }
    /// Adds kept `vertices` with their `blends` ([`Self::blends_since`]), as drawing them would.
    /// Not for pictures or depth scenes: their runs also need the batch's picture list or a scene
    /// pass of their own.
    pub fn replay(&mut self, vertices: &[HudVertex], blends: &[(std::ops::Range<u32>, Blend)]) {
        let start = self.vertices.len() as u32;
        self.vertices.extend_from_slice(vertices);
        for (run, blend) in blends {
            self.blend_range(start + run.start..start + run.end, *blend);
        }
    }
    /// `GuiGraphicsExtractor.textHighlight`: with `invert_text` the area's
    /// colours are inverted first (white text on a dark field turns blue on
    /// white), then blue is added.
    pub fn text_highlight(
        &mut self,
        atlas: &HudAtlas,
        (x, y, w, h): (f32, f32, f32, f32),
        invert_text: bool,
    ) {
        if invert_text {
            self.fill_with(
                atlas,
                [x, y, w, h],
                rgba(255, 255, 255, 255),
                GuiFill::Invert,
            );
        }
        self.fill_with(atlas, [x, y, w, h], rgba(0, 0, 255, 255), GuiFill::Additive);
    }
    /// Blurs what is drawn so far under `rect` (`[x, y, w, h]`), its corners rounded by
    /// `corner_radius`, by `strength` framebuffer pixels (`menuBackgroundBlurriness`'s unit).
    /// Draws nothing for a rectangle without area.
    pub fn blur_region(&mut self, rect: [f32; 4], corner_radius: f32, strength: f32) {
        let [x, y, w, h] = rect;
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let half = [w / 2.0, h / 2.0];
        let radius = corner_radius.clamp(0.0, half[0].min(half[1]));
        let start = self.vertices.len();
        // `uv` is the offset from the centre and `glint_uv` the half size, so a pose that
        // moves or scales the quad, or a clip that cuts it, keeps its corners.
        for [sx, sy] in [
            [-1.0, -1.0],
            [1.0, -1.0],
            [1.0, 1.0],
            [-1.0, -1.0],
            [1.0, 1.0],
            [-1.0, 1.0],
        ] {
            let offset = [sx * half[0], sy * half[1]];
            self.vertices.push(HudVertex {
                pos: [x + half[0] + offset[0], y + half[1] + offset[1]],
                uv: offset,
                color: u32::MAX,
                depth: radius,
                glint_uv: half,
                cit_tint: u32::MAX,
                text: 0,
            });
        }
        self.blend_since(start, Blend::Region(strength.to_bits()));
    }
    /// The [`Self::blur_region`] runs of `vertices`, in order, each with its strength.
    pub(crate) fn blur_regions(
        &self,
        vertices: std::ops::Range<u32>,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, f32)> + '_ {
        self.blends.iter().filter_map(move |(run, blend)| {
            let Blend::Region(strength) = *blend else {
                return None;
            };
            let run = run.start.max(vertices.start)..run.end.min(vertices.end);
            (!run.is_empty()).then(|| (run, f32::from_bits(strength)))
        })
    }
    /// The vertex ranges in order, each with its blend.
    pub fn runs(&self) -> Vec<(std::ops::Range<u32>, Blend)> {
        let mut out = Vec::new();
        let mut at = 0;
        for (r, blend) in &self.blends {
            if r.start > at {
                out.push((at..r.start, Blend::Alpha));
            }
            out.push((r.clone(), *blend));
            at = r.end;
        }
        let end = self.vertices.len() as u32;
        if end > at {
            out.push((at..end, Blend::Alpha));
        }
        out
    }
    fn runs_in(
        &self,
        vertices: std::ops::Range<u32>,
    ) -> SmallVec<[(std::ops::Range<u32>, Blend); 16]> {
        let mut runs = SmallVec::new();
        let mut at = vertices.start;
        for (range, blend) in &self.blends {
            if range.start > at {
                let start = at.max(vertices.start);
                let end = range.start.min(vertices.end);
                if start < end {
                    runs.push((start..end, Blend::Alpha));
                }
            }
            let start = range.start.max(vertices.start);
            let end = range.end.min(vertices.end);
            if start < end {
                runs.push((start..end, *blend));
            }
            at = at.max(range.end);
        }
        let end = (self.vertices.len() as u32).min(vertices.end);
        if at < end {
            runs.push((at.max(vertices.start)..end, Blend::Alpha));
        }
        runs
    }

    /// Emit an expanded Java quad in its original corner order.
    fn core_quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], color: [u32; 4]) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color: color[i],
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// `AbstractContainerScreen.init`: center in integer GUI coordinates.
    pub fn centered_origin(&self, width: f32, height: f32) -> (f32, f32) {
        (
            ((self.width - width) / 2.0).trunc(),
            ((self.height - height) / 2.0).trunc(),
        )
    }
    pub fn quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], color: u32) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color,
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// A quad whose texture is the `GLINT_TEXTURING` sample at `glint_uv`;
    /// `uv` is the item's atlas UV, which the shader masks by.
    pub fn quad_glint(
        &mut self,
        p: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        glint_uv: [[f32; 2]; 4],
        color: u32,
    ) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color,
                depth: 0.0,
                glint_uv: glint_uv[i],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    pub fn quad_3d(&mut self, p: [[f32; 3]; 4], uv: [[f32; 2]; 4], color: u32) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: [p[i][0], p[i][1]],
                uv: uv[i],
                color,
                depth: p[i][2],
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// A face of `GuiItemAtlas.drawToSlot`. A non-glint model uses the spare
    /// glint attribute for its three signed, quantized normal components.
    pub fn item_model_quad(
        &mut self,
        p: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        normal: [f32; 3],
        color: u32,
        material: ItemMaterial,
    ) {
        let start = self.vertices.len();
        self.quad_3d(p, uv, color);
        let normal = item_normal(normal);
        for v in &mut self.vertices[start..] {
            v.glint_uv[0] = normal;
        }
        self.blend_since(start, Blend::ItemModel(material));
    }
    /// `RenderTypes.armorCutoutNoCullGlint` (and the items' glint types) over a
    /// [`Self::quad_3d`] face: `uv` is the face's atlas UV,
    /// which the shader masks by, and `glint_uv` the transformed glint UV.
    /// `armor` samples `enchanted_glint_armor` (`ARMOR_ENTITY_GLINT`), otherwise
    /// `enchanted_glint_item`. Drawn by [`Self::depth_glint_since`].
    pub fn quad_3d_glint(
        &mut self,
        p: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        glint_uv: [[f32; 2]; 4],
        armor: bool,
    ) {
        let marker = if armor { 4.0 } else { 2.0 };
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: [p[i][0], p[i][1]],
                uv: [uv[i][0] + marker, uv[i][1]],
                color: u32::MAX,
                depth: p[i][2],
                glint_uv: glint_uv[i],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// Draw a sorted model with atlas and standalone faces sharing one depth range and pass.
    pub fn depth_materials_since(
        &mut self,
        start: usize,
        rect: [f32; 4],
        handles: impl Iterator<Item = Option<u32>>,
    ) {
        self.depth_materials_glint_since(start, self.vertices.len(), rect, handles);
    }

    /// Draw a sorted model with atlas and standalone faces, followed by glint faces from `glint`
    /// onward, all sharing one depth range and pass.
    pub fn depth_materials_glint_since(
        &mut self,
        start: usize,
        glint: usize,
        rect: [f32; 4],
        handles: impl Iterator<Item = Option<u32>>,
    ) {
        let glint = glint.clamp(start, self.vertices.len());
        let Some(clip) = self.normalize_depth_since(start, self.vertices.len(), 1.0, rect) else {
            return;
        };
        let pass = self.next_scene_pass;
        self.next_scene_pass += 1;
        for (i, handle) in handles.enumerate() {
            let blend = match handle {
                Some(handle) => Blend::DepthDynamicTexture(clip, handle, Some(pass)),
                None => Blend::DepthScene {
                    clip,
                    pass,
                    overlay: None,
                },
            };
            let at = (start + i * 6) as u32;
            match self.blends.last_mut() {
                Some((range, previous)) if *previous == blend && range.end == at => range.end += 6,
                _ => self.blends.push((at..at + 6, blend)),
            }
        }
        let end = self.vertices.len();
        if end > glint {
            self.blends
                .push((glint as u32..end as u32, Blend::DepthGlint(clip)));
        }
    }

    /// Keep per-vertex depth for an orthographic GUI model, with +z toward the viewer.
    pub fn depth_since(&mut self, start: usize, clip: [f32; 4]) {
        self.depth_glint_since(start, self.vertices.len(), clip);
    }
    /// `RenderPipelines.GLINT` after a GUI model: [`Self::depth_since`] for a model whose glint faces
    /// ([`Self::quad_3d_glint`]) follow its own from `glint`: both share the
    /// depth buffer, and the glint is drawn over the model in the same pass.
    pub fn depth_glint_since(&mut self, start: usize, glint: usize, clip: [f32; 4]) {
        let glint = glint.clamp(start, self.vertices.len());
        let Some(clip) = self.normalize_depth_since(start, self.vertices.len(), 1.0, clip) else {
            return;
        };
        // Separate previews clear depth independently, even if their scissors match.
        if glint > start {
            self.blends
                .push((start as u32..glint as u32, Blend::Depth(clip)));
        }
        let end = self.vertices.len();
        if end > glint {
            self.blends
                .push((glint as u32..end as u32, Blend::DepthGlint(clip)));
        }
    }

    /// Draw a GUI scene and the overlays after it in one isolated depth pass.
    /// `overlay_start` is the first overlay vertex; each run gives an exclusive
    /// end vertex and a depth mode. The contiguous runs cover all vertices
    /// from `overlay_start` onward. Overlays never write depth.
    pub fn depth_overlays_since(
        &mut self,
        start: usize,
        overlay_start: usize,
        clip: [f32; 4],
        runs: impl IntoIterator<Item = (usize, OverlayDepth)>,
    ) {
        let end = self.vertices.len();
        debug_assert!((start..=end).contains(&overlay_start));
        if overlay_start == end {
            self.depth_since(start, clip);
            return;
        }
        // The base scene keeps its own depth precision: overlays far from it are clamped
        // instead of widening the range. Its farthest face sits at half depth, so an
        // overlay clamped behind it still fails the test there.
        let base_end = if start < overlay_start {
            overlay_start
        } else {
            end
        };
        let Some(clip) = self.normalize_depth_since(start, base_end, 0.5, clip) else {
            return;
        };
        // The pass identity stays the same even if CPU clipping removes its
        // first run. Adjacent scenes may have identical scissors and modes.
        let pass = self.next_scene_pass;
        self.next_scene_pass += 1;
        let first_run = self.blends.len();
        if start < overlay_start {
            self.blends.push((
                start as u32..overlay_start as u32,
                Blend::DepthScene {
                    clip,
                    pass,
                    overlay: None,
                },
            ));
        }
        let mut at = overlay_start;
        for (run_end, mode) in runs {
            debug_assert!((at..=end).contains(&run_end));
            if at == run_end {
                continue;
            }
            let blend = Blend::DepthScene {
                clip,
                pass,
                overlay: Some(mode),
            };
            match self.blends[first_run..].last_mut() {
                Some((last, prev)) if *prev == blend => last.end = run_end as u32,
                _ => self.blends.push((at as u32..run_end as u32, blend)),
            }
            at = run_end;
        }
        debug_assert_eq!(at, end);
    }

    /// Maps the depth range of `start..base_end` onto `0..=far` (nearest first) for every
    /// vertex from `start`, clamping those outside it to `0..=1`.
    fn normalize_depth_since(
        &mut self,
        start: usize,
        base_end: usize,
        far: f32,
        clip: [f32; 4],
    ) -> Option<[u32; 4]> {
        if start >= self.vertices.len() {
            return None;
        }
        let (min, max) = self.vertices[start..base_end]
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), v| {
                (min.min(v.depth), max.max(v.depth))
            });
        let vertices = &mut self.vertices[start..];
        let span = max - min;
        if span.is_infinite() {
            // Opposite finite depths can overflow the span before division.
            let max = max * 0.5;
            let span = max - min * 0.5;
            for v in vertices {
                v.depth = ((max - v.depth * 0.5) / span * far).clamp(0.0, 1.0);
            }
        } else {
            let span = span.max(f32::EPSILON);
            for v in vertices {
                v.depth = ((max - v.depth) / span * far).clamp(0.0, 1.0);
            }
        }
        let clip = match self.placement {
            Some(to) => {
                let [x0, y0, x1, y1] = clip;
                [to.at(0, x0), to.at(1, y0), to.at(0, x1), to.at(1, y1)]
            }
            None => clip,
        };
        let [x0, y0, x1, y1] = clip.map(|v| (v * self.scale).max(0.0) as u32);
        Some([x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)])
    }
    pub fn rect_uv(&mut self, x: f32, y: f32, w: f32, h: f32, r: Rect, color: u32) {
        self.quad(
            [[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
            color,
        );
    }
    pub fn sprite(&mut self, atlas: &HudAtlas, name: &str, x: f32, y: f32) {
        if let Some(r) = atlas.sprites.get(name).copied() {
            self.rect_uv(x, y, r.w as f32, r.h as f32, r, u32::MAX);
        }
    }
    pub fn sprite_scaled(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
    ) {
        if let Some(r) = atlas.sprites.get(name).copied() {
            self.rect_uv(x, y, w, h, r, color);
        }
    }
    /// Draw part of a sprite, `fraction` of its width from the left.
    pub fn sprite_part(&mut self, atlas: &HudAtlas, name: &str, x: f32, y: f32, fraction: f32) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            let w = r.w as f32 * fraction;
            r.u1 = r.u0 + (r.u1 - r.u0) * fraction;
            self.rect_uv(x, y, w, r.h as f32, r, u32::MAX);
        }
    }
    /// Runs `draw`, then scales what it drew by `scale` about `origin` and moves it by
    /// `offset`, in GUI px: the vertices and, unlike [`Self::scale_since`], the scissors drawn
    /// with them. A depth scissor is in whole pixels, so it is cut from the clip where it ends
    /// up, as `draw` sets it. Not for nesting.
    pub fn draw_transformed(
        &mut self,
        origin: [f32; 2],
        scale: f32,
        offset: [f32; 2],
        draw: impl FnOnce(&mut Self),
    ) {
        if scale == 1.0 && offset == [0.0; 2] {
            draw(self);
            return;
        }
        let start = self.vertices.len();
        let placement = Placement {
            origin,
            scale,
            offset,
        };
        self.placement = Some(placement);
        draw(self);
        self.placement = None;
        let to = |axis, at| placement.at(axis, at);
        for v in &mut self.vertices[start..] {
            v.pos = [to(0, v.pos[0]), to(1, v.pos[1])];
        }
        let start = start as u32;
        let first = self.blends.partition_point(|(range, _)| range.end <= start);
        // The run at `start` can have been coalesced with what was drawn just before it.
        if let Some((range, blend)) = self.blends.get_mut(first)
            && range.start < start
        {
            let tail = (start..range.end, *blend);
            range.end = start;
            self.blends.insert(first + 1, tail);
        }
        // These scissors are `[x0, y0, x1, y1]` in GUI px, as float bits.
        let gui = |clip: [u32; 4]| {
            let [x0, y0, x1, y1] = clip.map(f32::from_bits);
            [to(0, x0), to(1, y0), to(0, x1), to(1, y1)].map(f32::to_bits)
        };
        for (range, blend) in &mut self.blends {
            if range.start < start {
                continue;
            }
            if let Blend::GuiFill(_, Some(clip)) | Blend::PackBlitClipped(_, clip) = blend {
                *clip = gui(*clip);
            }
        }
    }
    /// Clip the quads drawn since `start` to `[x0, x1) x [y0, y1)` (the
    /// GUI scissor): axis-aligned quads are cut with their UVs, others (item
    /// triangles) are clipped as polygons.
    /// Scale the vertices pushed since `start` about `(cx, cy)` (a GUI pose
    /// matrix of translate, scale, translate back).
    pub fn scale_since(&mut self, start: usize, cx: f32, cy: f32, sx: f32, sy: f32) {
        for v in &mut self.vertices[start..] {
            v.pos[0] = cx + (v.pos[0] - cx) * sx;
            v.pos[1] = cy + (v.pos[1] - cy) * sy;
        }
    }
    pub fn clip_since(&mut self, start: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
        let start_vertex = start as u32;
        let first = self
            .blends
            .partition_point(|(range, _)| range.end <= start_vertex);
        // A scissor can start in a run coalesced with the fill immediately before it.
        if let Some((range, blend)) = self.blends.get_mut(first)
            && range.start < start_vertex
        {
            let tail = (start_vertex..range.end, *blend);
            range.end = start_vertex;
            self.blends.insert(first + 1, tail);
        }
        let bounds = [x0, y0, x1, y1];
        for (range, blend) in &mut self.blends[first..] {
            if range.start >= start_vertex {
                blend.scissor_core(bounds);
            }
        }
        let mut blends = self.blends[first..].iter().peekable();
        let mut scissored = |read: usize| {
            let read = read as u32;
            while blends.peek().is_some_and(|(range, _)| range.end <= read) {
                blends.next();
            }
            blends.peek().is_some_and(|(range, blend)| {
                range.contains(&read) && blend.core_scissor().is_some()
            })
        };
        // Cut where the quads are. The kept ones move down over what is gone, rather than taking
        // all of them out and putting them back. Only when a cut quad grows past what is still
        // to be read is the rest taken out and put back after it.
        let count = (self.vertices.len() - start) / 6;
        let mut moved = Vec::with_capacity(count + 1);
        let mut cut = Vec::new();
        let mut write = start;
        let mut index = 0;
        let mut appending = false;
        while index < count {
            let read = start + index * 6;
            let q: [HudVertex; 6] = self.vertices[read..read + 6].try_into().expect("six");
            moved.push(write as u32);
            index += 1;
            let inside = if scissored(read) {
                if !intersects_scissor(&q, bounds) {
                    continue;
                }
                true
            } else {
                q.iter()
                    .all(|v| v.pos[0] >= x0 && v.pos[0] <= x1 && v.pos[1] >= y0 && v.pos[1] <= y1)
            };
            if inside {
                if write != read {
                    self.vertices.copy_within(read..read + 6, write);
                }
                write += 6;
                continue;
            }
            cut.clear();
            clip_quad(q, bounds, &mut cut);
            if write + cut.len() <= read + 6 {
                self.vertices[write..write + cut.len()].copy_from_slice(&cut);
                write += cut.len();
                continue;
            }
            let rest: Vec<[HudVertex; 6]> = self.vertices[read + 6..start + count * 6]
                .as_chunks::<6>()
                .0
                .to_vec();
            self.vertices.truncate(write);
            self.vertices.extend_from_slice(&cut);
            for (offset, q) in rest.into_iter().enumerate() {
                moved.push(self.vertices.len() as u32);
                if scissored(read + (offset + 1) * 6) {
                    if intersects_scissor(&q, bounds) {
                        self.vertices.extend_from_slice(&q);
                    }
                } else {
                    clip_quad(q, bounds, &mut self.vertices);
                }
            }
            appending = true;
            break;
        }
        if !appending {
            self.vertices.truncate(write);
        }
        moved.push(self.vertices.len() as u32);
        let at = |v: u32| moved[((v as usize).saturating_sub(start) / 6).min(moved.len() - 1)];
        for (range, _) in &mut self.blends[first..] {
            if range.start as usize >= start {
                *range = at(range.start)..at(range.end);
            }
        }
        self.blends.retain(|(range, _)| !range.is_empty());
    }
    /// `blit` of the top-left `w x h` texels of a `tw x th` texture.
    pub fn sprite_region(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        [x, y, w, h]: [f32; 4],
        tw: f32,
        th: f32,
    ) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            r.u1 = r.u0 + (r.u1 - r.u0) * w / tw;
            r.v1 = r.v0 + (r.v1 - r.v0) * h / th;
            self.rect_uv(x, y, w, h, r, u32::MAX);
        }
    }
    /// `GuiGraphicsExtractor.fill`: a solid rectangle on `RenderPipelines.GUI`.
    pub fn fill(&mut self, atlas: &HudAtlas, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.fill_with(atlas, [x, y, w, h], color, GuiFill::Alpha);
    }

    fn fill_with(&mut self, atlas: &HudAtlas, [x, y, w, h]: [f32; 4], color: u32, mode: GuiFill) {
        let start = self.vertices.len();
        let r = atlas.white;
        if atlas.gui_shader.is_some() {
            // Java's solid fills put the larger coordinate first on both axes.
            let x1 = x.min(x + w);
            let y1 = y.min(y + h);
            let x0 = x.max(x + w);
            let y0 = y.max(y + h);
            let uv = [(r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0];
            self.core_quad(
                [[x0, y0], [x0, y1], [x1, y1], [x1, y0]],
                [uv; 4],
                [color; 4],
            );
            self.blend_since(start, Blend::GuiFill(mode, None));
        } else {
            let blend = match mode {
                GuiFill::Alpha => Blend::Alpha,
                GuiFill::Invert => Blend::Invert,
                GuiFill::Additive => Blend::Additive,
            };
            self.fill_native(atlas, [x, y, w, h], color, blend);
        }
    }
    /// A solid rectangle drawn natively with `blend`, never with the pack's `core/gui`: for
    /// fills whose own pipeline replaces `RenderPipelines.GUI` (the End portal, an inverting
    /// crosshair), so their vertices are recorded under that one blend only.
    pub fn fill_native(
        &mut self,
        atlas: &HudAtlas,
        [x, y, w, h]: [f32; 4],
        color: u32,
        blend: Blend,
    ) {
        let start = self.vertices.len();
        let r = atlas.white;
        let u = (r.u0 + r.u1) / 2.0;
        let v = (r.v0 + r.v1) / 2.0;
        self.rect_uv(
            x,
            y,
            w,
            h,
            Rect {
                u0: u,
                v0: v,
                u1: u,
                v1: v,
                ..r
            },
            color,
        );
        self.blend_since(start, blend);
    }
    /// `Font.prepareBackground`: the rectangle behind a world text. Vanilla draws it as an effect
    /// glyph of the text itself, so it is a pack's `core/text` that draws it, not its `core/gui`.
    pub fn text_background(&mut self, atlas: &HudAtlas, rect: [f32; 4], color: u32) {
        let start = self.vertices.len();
        self.fill_native(atlas, rect, color, Blend::Alpha);
        if atlas.text_shaders.has_world()
            && let Some(effect) = atlas.font.page_white()
        {
            stamp_text_effect(&mut self.vertices[start..], effect);
        }
    }
    /// Any four-cornered shape in one colour, corners in order round it.
    pub fn fill_quad(&mut self, atlas: &HudAtlas, corners: [[f32; 2]; 4], color: u32) {
        let w = atlas.white;
        let uv = [(w.u0 + w.u1) / 2.0, (w.v0 + w.v1) / 2.0];
        self.quad(corners, [uv; 4], color);
    }
    /// `GuiGraphicsExtractor.fillGradient`: `top` to `bottom`, down the rectangle.
    pub fn fill_gradient(
        &mut self,
        atlas: &HudAtlas,
        (x, y, w, h): (f32, f32, f32, f32),
        top: u32,
        bottom: u32,
    ) {
        self.fill_corners(atlas, [x, y, w, h], [top, top, bottom, bottom]);
    }
    /// A rectangle blended between its corners' colours: top left, top right, bottom right,
    /// bottom left.
    pub fn fill_corners(&mut self, atlas: &HudAtlas, [x, y, w, h]: [f32; 4], colours: [u32; 4]) {
        let r = atlas.white;
        let uv = [(r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0];
        let [top_left, top_right, bottom_right, bottom_left] = colours;
        if atlas.gui_shader.is_some() {
            let start = self.vertices.len();
            self.core_quad(
                [[x, y], [x, y + h], [x + w, y + h], [x + w, y]],
                [uv; 4],
                [top_left, bottom_left, bottom_right, top_right],
            );
            self.blend_since(start, Blend::GuiFill(GuiFill::Alpha, None));
            return;
        }
        let p = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
        self.core_quad(p, [uv; 4], colours);
    }
    pub fn text_width(atlas: &HudAtlas, text: &str) -> f32 {
        atlas.font.width(text)
    }
    /// Draw plain text (legacy `§` codes are honoured); returns the advance.
    pub fn text(
        &mut self,
        atlas: &HudAtlas,
        text: &str,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        let mut scratch = HudGlyphScratch::new();
        self.text_with_scratch(atlas, text, x, y, color, shadow, &mut scratch)
    }
    /// [`Self::text`], reusing `scratch` for staged glyphs across draws.
    pub fn text_with_scratch(
        &mut self,
        atlas: &HudAtlas,
        text: &str,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        if !crate::lang::bidirectional() && text.is_ascii() {
            scratch.0.clear();
            let cursor = prepare_glyphs_plain_ascii(
                &atlas.font,
                text,
                x,
                color,
                atlas.text_shaders.has_gui(),
                &mut scratch.0,
            );
            self.emit_prepared_glyphs(atlas, &scratch.0, y, shadow, false, None);
            scratch.0.clear();
            return cursor - x;
        }
        let t = if text.contains('§') {
            crate::text::Text::legacy(text)
        } else {
            crate::text::Text::literal(text)
        };
        self.text_styled_with_scratch(atlas, &t, x, y, color, shadow, scratch)
    }
    /// Font.drawInternal: styled glyphs, shadows first, with bold, italic,
    /// underline and strikethrough. `color` is the default colour and alpha.
    pub fn text_styled(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            false,
            None,
            atlas.text_shaders.has_gui(),
        )
    }
    /// [`Self::text_styled`] scaled by `scale` about `(x, y)`, as a pose scale
    /// about that point draws it: the glyphs and their shadow grow from the
    /// line's top left. Returns the drawn width, the unscaled advance times
    /// `scale`. A scale of 1.0 draws exactly as `text_styled` does; a scale
    /// that is not finite, zero or negative draws nothing and returns 0.
    pub fn text_styled_scaled(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scale: f32,
    ) -> f32 {
        if !scale.is_finite() || scale <= 0.0 {
            return 0.0;
        }
        let start = self.vertices.len();
        let width = self.text_styled(atlas, text, x, y, color, shadow);
        if scale != 1.0 {
            self.scale_since(start, x, y, scale, scale);
        }
        width * scale
    }
    /// [`Self::text_styled`], reusing `scratch` for staged glyphs across draws.
    pub fn text_styled_with_scratch(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        self.styled_text_into(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            false,
            None,
            atlas.text_shaders.has_gui(),
            scratch,
        )
    }
    /// `text_styled` for text drawn in the world (`TextRenderable.render`
    /// with `flat` false): each quad's `depth` is its z in text units, the
    /// glyphs `Font.SHADOW_DEPTH` in front of their shadow, a bold copy 0.001
    /// in front of its glyph and the lines 0.01 (`BakedSheetGlyph`), so they
    /// do not fight over the same pixels.
    pub fn text_styled_world(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            true,
            None,
            atlas.text_shaders.has_world(),
        )
    }
    /// `Font.prepare8xTextOutline`: eight glyph offsets in the outline color,
    /// then the original text. Returns (advance, first front-text vertex), so
    /// world rendering can use POLYGON_OFFSET for the front and NORMAL for
    /// its outline. Offsets use each glyph's own shadow offset (unihex: 0.5).
    pub fn text_styled_outline_world(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        outline: u32,
    ) -> (f32, usize) {
        let mut scratch = HudGlyphScratch::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                if dx != 0 || dy != 0 {
                    self.styled_text_into(
                        atlas,
                        text,
                        x,
                        y,
                        color,
                        false,
                        true,
                        Some((outline, [dx as f32, dy as f32])),
                        atlas.text_shaders.has_world(),
                        &mut scratch,
                    );
                }
            }
        }
        let front = self.vertices.len();
        (
            self.styled_text_into(
                atlas,
                text,
                x,
                y,
                color,
                false,
                true,
                None,
                atlas.text_shaders.has_world(),
                &mut scratch,
            ),
            front,
        )
    }
    fn styled_text(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
        use_pages: bool,
    ) -> f32 {
        let mut scratch = HudGlyphScratch::new();
        self.styled_text_into(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            world,
            outline,
            use_pages,
            &mut scratch,
        )
    }
    fn styled_text_into(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
        use_pages: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        scratch.0.clear();
        let cursor = if is_plain_ltr_ascii(text) {
            prepare_glyphs_ascii(
                &atlas.font,
                text,
                x,
                color,
                world,
                use_pages,
                &mut scratch.0,
            )
        } else {
            prepare_glyphs_general(
                &atlas.font,
                text,
                x,
                color,
                world,
                use_pages,
                &mut scratch.0,
                &mut self.inline_profiles,
            )
        };
        self.emit_prepared_glyphs(atlas, &scratch.0, y, shadow, world, outline);
        scratch.0.clear();
        cursor - x
    }

    fn emit_prepared_glyphs(
        &mut self,
        atlas: &HudAtlas,
        glyphs: &[PreparedGlyph],
        y: f32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
    ) {
        let font = &atlas.font;
        self.patches.extend(font.take_patches());
        let white = font.white();
        let has_shadow = outline.is_none()
            && (shadow
                || glyphs
                    .iter()
                    .any(|glyph| glyph.custom_shadow.is_some_and(|color| color != 0)));
        let passes: &[bool] = if has_shadow { &[true, false] } else { &[false] };
        // ARGB.scaleRGB(color, 0.25): the default shadow colour.
        let shade = |c: u32| {
            let b = c.to_le_bytes();
            rgba(
                (f32::from(b[0]) * 0.25) as u8,
                (f32::from(b[1]) * 0.25) as u8,
                (f32::from(b[2]) * 0.25) as u8,
                b[3],
            )
        };
        for &is_shadow in passes {
            for prepared in glyphs {
                let gx = prepared.x;
                let native_rect = prepared.glyph.rect;
                let page = prepared.page;
                let effect = prepared.effect;
                let g = page.map_or(prepared.glyph, |p| p.glyph);
                let c = prepared.color;
                let custom_shadow = prepared.custom_shadow;
                let shadow_color = if let Some(argb) = custom_shadow {
                    let text_alpha = (c >> 24) as u8 as u16;
                    let shadow_alpha = (argb >> 24) as u8 as u16;
                    let alpha = (shadow_alpha * text_alpha / 255) as u8;
                    rgba((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, alpha)
                } else {
                    shade(c)
                };
                let has_shadow = outline.is_none()
                    && (custom_shadow.is_some_and(|argb| argb != 0)
                        || custom_shadow.is_none() && shadow)
                    && !(world && shadow_color == 0);
                if is_shadow && !has_shadow {
                    continue;
                }
                let (dx, col) = if is_shadow {
                    (g.offset, shadow_color)
                } else {
                    (0.0, c)
                };
                let (px, py, col) = if let Some((color, [dx, dy])) = outline {
                    (gx + dx * g.offset, y + dy * g.offset, color)
                } else {
                    (gx + dx, y + dx, col)
                };
                if let Some(object) = &prepared.object {
                    // `PlainTextRenderable.render`: sprite glyphs use the same
                    // shadow colour and offset as text, with the front at SHADOW_DEPTH.
                    let start = self.vertices.len();
                    self.draw_inline_object(atlas, object, px, py - 1.0, col);
                    if world && matches!(object, crate::text::InlineObject::Atlas { .. }) {
                        for v in &mut self.vertices[start..] {
                            // A page's UV rides in `glint_uv`; `uv` stays for native drawing.
                            v.glint_uv = v.uv;
                            v.set_font_page(ATLAS_PAGE);
                        }
                    }
                    if world && has_shadow && !is_shadow {
                        for v in &mut self.vertices[start..] {
                            v.depth = 0.03;
                        }
                    }
                    continue;
                }
                let shear = |v: f32| if prepared.italic { 1.0 - 0.25 * v } else { 0.0 };
                let thick = if prepared.bold { 0.1 } else { 0.0 };
                let draw = |batch: &mut Self, ox: f32| match g.rect {
                    Some(r) => {
                        let (x0, x1, y0, y1) = (
                            px + ox + g.left,
                            px + ox + g.right,
                            py + g.top,
                            py + g.bottom,
                        );
                        batch.quad(
                            [
                                [x0 + shear(g.top) - thick, y0 - thick],
                                [x1 + shear(g.top) + thick, y0 - thick],
                                [x1 + shear(g.bottom) + thick, y1 + thick],
                                [x0 + shear(g.bottom) - thick, y1 + thick],
                            ],
                            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
                            col,
                        );
                        if let Some(page) = page.filter(|p| p.page != 0) {
                            let vertices = &mut batch.vertices;
                            let start = vertices.len() - 6;
                            let stock = native_rect.unwrap_or(white);
                            for (v, (u, y)) in vertices[start..].iter_mut().zip([
                                (stock.u0, stock.v0),
                                (stock.u1, stock.v0),
                                (stock.u1, stock.v1),
                                (stock.u0, stock.v0),
                                (stock.u1, stock.v1),
                                (stock.u0, stock.v1),
                            ]) {
                                v.glint_uv = v.uv;
                                v.uv = [u, y];
                                v.set_font_page(page.page);
                            }
                        }
                    }
                    None if g.right > 0.0 => {
                        // SpecialGlyphs.MISSING: a 5x8 outline.
                        let (bx, by) = (px + ox, py);
                        for (fx, fy, fw, fh) in [
                            (0.0, 0.0, 5.0, 1.0),
                            (0.0, 7.0, 5.0, 1.0),
                            (0.0, 1.0, 1.0, 6.0),
                            (4.0, 1.0, 1.0, 6.0),
                        ] {
                            batch.rect_uv(bx + fx, by + fy, fw, fh, white, col);
                        }
                    }
                    None => {}
                };
                let base = if has_shadow && !is_shadow { 0.03 } else { 0.0 };
                let lift = |batch: &mut Self, start: usize, z: f32| {
                    if world {
                        for v in &mut batch.vertices[start..] {
                            v.depth = z;
                        }
                    }
                };
                let glyph_start = self.vertices.len();
                draw(self, 0.0);
                lift(self, glyph_start, base);
                if prepared.bold {
                    let start = self.vertices.len();
                    draw(self, g.offset);
                    lift(self, start, base + 0.001);
                }
                let x0 = if prepared.first { px - 1.0 } else { px };
                let start = self.vertices.len();
                if prepared.strike {
                    self.rect_uv(x0, py + 3.5, px + prepared.advance - x0, 1.0, white, col);
                }
                if prepared.underline {
                    self.rect_uv(x0, py + 8.0, px + prepared.advance - x0, 1.0, white, col);
                }
                lift(self, start, base + 0.01);
                if let Some(effect) = effect {
                    stamp_text_effect(&mut self.vertices[start..], effect);
                }
                if !world {
                    for v in &mut self.vertices[glyph_start..] {
                        if v.text == 0 {
                            v.text = NATIVE_HUD_TEXT;
                        }
                    }
                }
            }
        }
    }

    fn draw_inline_object(
        &mut self,
        atlas: &HudAtlas,
        object: &crate::text::InlineObject,
        x: f32,
        y: f32,
        tint: u32,
    ) {
        use crate::text::InlineObject;
        match object {
            InlineObject::Player { profile, hat, .. } => {
                let id = crate::skins::parse_profile(profile).id;
                let name = inline_profile_name(profile);
                let by_id = atlas.object_skins.get(&format!("id:{id:032x}"));
                let by_name = name.and_then(|name| {
                    atlas
                        .object_skins
                        .get(&format!("name:{}", name.to_ascii_lowercase()))
                });
                let resolved = if profile.get("id").is_some() {
                    by_id.or(by_name)
                } else {
                    by_name.or(by_id)
                };
                let default = crate::tab_list::default_skin(id);
                let skin = resolved
                    .filter(|path| atlas.sprites.contains_key(*path))
                    .map_or(default, String::as_str);
                let Some(rect) = atlas.sprites.get(skin).copied() else {
                    return;
                };
                for u in [8.0, 40.0].into_iter().take(if *hat { 2 } else { 1 }) {
                    let du = (rect.u1 - rect.u0) / 64.0;
                    let dv = (rect.v1 - rect.v0) / 64.0;
                    self.rect_uv(
                        x,
                        y,
                        8.0,
                        8.0,
                        Rect {
                            u0: rect.u0 + du * u,
                            v0: rect.v0 + dv * 8.0,
                            u1: rect.u0 + du * (u + 8.0),
                            v1: rect.v0 + dv * 16.0,
                            w: 8,
                            h: 8,
                        },
                        tint,
                    );
                }
            }
            InlineObject::Atlas {
                atlas: atlas_name,
                sprite,
                ..
            } => {
                let dynamic = &atlas.dynamic_sprites;
                if !dynamic.is_empty()
                    && atlas_name.strip_prefix("minecraft:").unwrap_or(atlas_name) == "gui"
                    && let Some(&handle) = dynamic
                        .get(sprite.as_str())
                        .or_else(|| dynamic.get(&gui_sprite::atlas_key_of_gui_sprite(sprite)))
                {
                    let start = self.vertices.len();
                    self.rect_uv(
                        x,
                        y,
                        8.0,
                        8.0,
                        Rect {
                            u0: 0.0,
                            v0: 0.0,
                            u1: 1.0,
                            v1: 1.0,
                            w: 8,
                            h: 8,
                        },
                        tint,
                    );
                    self.blend_since(start, Blend::DynamicTexture(handle));
                } else if let Some(rect) = atlas.inline_object_sprite(object) {
                    self.rect_uv(x, y, 8.0, 8.0, rect, tint);
                }
            }
        }
    }

    /// SubmitNodeCollection.submitNameTag's text in its own space (x right,
    /// y down, in GUI pixels): centred at `-Font.width / 2`, drawn as
    /// Font.prepareText draws any text (styles, fonts and glyph boxes; no
    /// shadow), over `background` (RGBA) unless its alpha is 0. Returns how
    /// many vertices at the start of the batch are the background.
    pub fn name_tag(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        y: f32,
        color: u32,
        background: u32,
    ) -> usize {
        let x = -atlas.font.width_text(text) / 2.0;
        let start = self.vertices.len();
        let advance = self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            false,
            false,
            None,
            atlas.text_shaders.has_world(),
        );
        if background >> 24 == 0 {
            return 0;
        }
        // PreparedTextBuilder.markBackground: one pixel round the advances,
        // from a pixel above the line to 9 below its top.
        let glyphs = self.vertices.split_off(start);
        self.text_background(atlas, [x - 1.0, y - 1.0, advance + 1.0, 10.0], background);
        let behind = self.vertices.len() - start;
        self.vertices.extend(glyphs);
        behind
    }
}

/// True when `text` is pure ASCII in a left-to-right language: no legacy `§` codes
/// (U+00A7), no U+FFFC inline objects, and no directional/RTL characters (>= U+0590),
/// so `Text::resolved()` and `bidi::visual()` are exact no-ops.
fn is_plain_ltr_ascii(text: &crate::text::Text) -> bool {
    !crate::lang::bidirectional() && text.spans.iter().all(|span| span.text.is_ascii())
}

fn prepare_glyphs_plain_ascii(
    font: &crate::font::Font,
    text: &str,
    x: f32,
    color: u32,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
) -> f32 {
    let default_style = crate::text::Style::default();
    let mut cursor = x;
    for byte in text.bytes() {
        let ch = char::from(byte);
        let mut g = font.glyph(ch);
        let page = if use_pages {
            font.page_glyph(ch, &default_style)
        } else {
            None
        };
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        let advance = page.map_or(g.advance, |p| p.glyph.advance);
        glyphs.push(PreparedGlyph {
            x: cursor,
            glyph: g,
            page,
            effect: None,
            color,
            custom_shadow: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            first: glyphs.is_empty(),
            advance,
            object: None,
        });
        cursor += advance;
    }
    cursor
}

fn prepare_glyphs_ascii(
    font: &crate::font::Font,
    text: &crate::text::Text,
    x: f32,
    color: u32,
    world: bool,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
) -> f32 {
    let alpha = (color >> 24) as u8;
    let mut cursor = x;
    let mut previous = None;
    for span in &text.spans {
        if span.text.is_empty() {
            continue;
        }
        let style = &span.style;
        let style_changed = world && previous != Some(style);
        previous = Some(style);
        let c = style.color.map_or(color, |rgb| {
            rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
        });
        let bold = style.is_bold();
        let italic = style.is_italic();
        let underline = style.underlined == Some(true);
        let strike = style.strikethrough == Some(true);
        let obfuscated = style.obfuscated == Some(true);
        let effect = if use_pages && (underline || strike) {
            font.page_white()
        } else {
            None
        };
        for (j, byte) in span.text.bytes().enumerate() {
            let ch = char::from(byte);
            let first = glyphs.is_empty() || (j == 0 && style_changed);
            let mut g = font.glyph_styled(ch, style);
            let page;
            if obfuscated && ch != ' ' {
                let source_advance = if use_pages {
                    font.page_metric(ch, style).map_or(g.advance, |m| m.advance)
                } else {
                    g.advance
                };
                (g, page) = font.obfuscated_glyphs(style, source_advance, use_pages);
            } else {
                page = if use_pages {
                    font.page_glyph(ch, style)
                } else {
                    None
                };
            }
            if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
                g.rect = font.native_missing_rect();
            }
            let drawn_glyph = page.map_or(g, |p| p.glyph);
            let advance = drawn_glyph.advance + if bold { drawn_glyph.offset } else { 0.0 };
            glyphs.push(PreparedGlyph {
                x: cursor,
                glyph: g,
                page,
                effect,
                color: c,
                custom_shadow: style.shadow_color,
                bold,
                italic,
                underline,
                strike,
                first,
                advance,
                object: None,
            });
            cursor += advance;
        }
    }
    cursor
}

fn prepare_glyphs_general(
    font: &crate::font::Font,
    text: &crate::text::Text,
    x: f32,
    color: u32,
    world: bool,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
    inline_profiles: &mut Vec<std::sync::Arc<serde_json::Value>>,
) -> f32 {
    // StringDecomposer.iterateFormatted inside Font.drawInternal:
    // `§` codes inside a span restyle what follows and are not drawn.
    let text = text.resolved();
    // Language.getVisualOrder: shaped and reordered for right-to-left text.
    let text = crate::bidi::visual(&text);
    let alpha = (color >> 24) as u8;
    let mut cursor = x;
    let mut previous = None;
    for (i, (ch, style)) in text.chars().enumerate() {
        let object = (ch == '\u{fffc}')
            .then_some(style.inline_object.as_ref())
            .flatten();
        if let Some(crate::text::InlineObject::Player { profile, .. }) = object
            && inline_profiles.len() < 256
            && !inline_profiles.contains(profile)
        {
            inline_profiles.push(profile.clone());
        }
        // Font.PreparedTextBuilder.accept: lines start 1 left of a
        // sequence's first character. Language.getVisualOrder makes a
        // sequence of each run of one style, which world text has.
        let first = i == 0 || world && previous != Some(style);
        previous = Some(style);
        // The style's font (`Style.getFont`), the default one unless set.
        let mut g = if object.is_some() {
            crate::font::Glyph {
                rect: None,
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 8.0,
                advance: 8.0,
                offset: 1.0,
            }
        } else {
            font.glyph_styled(ch, style)
        };
        // Font.StringRenderOutput.accept: obfuscated characters draw a
        // random glyph of the same width each frame.
        let page;
        if object.is_none() && style.obfuscated == Some(true) && ch != ' ' {
            let source_advance = if use_pages {
                font.page_metric(ch, style).map_or(g.advance, |m| m.advance)
            } else {
                g.advance
            };
            (g, page) = font.obfuscated_glyphs(style, source_advance, use_pages);
        } else {
            page = if use_pages && object.is_none() {
                font.page_glyph(ch, style)
            } else {
                None
            };
        }
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        let effect =
            if use_pages && (style.underlined == Some(true) || style.strikethrough == Some(true)) {
                font.page_white()
            } else {
                None
            };
        let c = style.color.map_or(color, |rgb| {
            rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
        });
        let bold = object.is_none() && style.is_bold();
        let drawn_glyph = page.map_or(g, |p| p.glyph);
        let advance = drawn_glyph.advance + if bold { drawn_glyph.offset } else { 0.0 };
        glyphs.push(PreparedGlyph {
            x: cursor,
            glyph: g,
            page,
            effect,
            color: c,
            custom_shadow: style.shadow_color,
            bold,
            italic: style.is_italic(),
            underline: style.underlined == Some(true),
            strike: style.strikethrough == Some(true),
            first,
            advance,
            object: object.cloned(),
        });
        cursor += advance;
    }
    cursor
}

fn inline_profile_name(profile: &serde_json::Value) -> Option<&str> {
    profile
        .as_str()
        .or_else(|| profile.get("name").and_then(serde_json::Value::as_str))
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HudUniform {
    size: [f32; 4],
    /// `EndPortalFill`: the two sprites, then the game time in x.
    end_portal: [[f32; 4]; 3],
}
impl HudUniform {
    fn new(size: [f32; 4], fill: EndPortalFill, glint_colour: u32) -> Self {
        let [r, g, b, _] = glint_colour.to_le_bytes().map(|c| f32::from(c) / 255.0);
        let tint = if glint_colour == 0 {
            [-1.0, 0.0, 0.0]
        } else {
            [r, g, b]
        };
        Self {
            size,
            end_portal: [
                fill.sprites[0],
                fill.sprites[1],
                [fill.game_time, tint[0], tint[1], tint[2]],
            ],
        }
    }
}
use crate::gfx::hud_coverage::{self, Pipeline};
use crate::gfx::reuse::{side_by_side, together};

fn item_normal(normal: [f32; 3]) -> f32 {
    normal.into_iter().enumerate().fold(0u32, |bits, (i, n)| {
        bits | (((n.clamp(-1.0, 1.0) * 127.0).round() as i32 + 127) as u32) << (i * 8)
    }) as f32
}

/// `BlendFunction.INVERT`: ONE_MINUS_DST_COLOR, ONE_MINUS_SRC_COLOR, ONE, ZERO.
const GUI_INVERT: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::OneMinusDst,
        dst_factor: wgpu::BlendFactor::OneMinusSrc,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent::REPLACE,
};
const GUI_ADD: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
};
/// `BlendFunction.ADDITIVE`: ONE, ONE.
const GUI_ADDITIVE: wgpu::BlendState = wgpu::BlendState {
    color: GUI_ADD,
    alpha: GUI_ADD,
};

pub struct HudRenderer {
    pictures: HashMap<u64, pictures::GpuPicture>,
    pack_sprite_animation: Option<pack_sprites::Animation>,
    pack_sprite_upload_failed: bool,
    dynamic_groups: HashMap<u32, (u64, wgpu::BindGroup)>,
    dynamic_missing_group: Option<wgpu::BindGroup>,
    pub sprite_animations: Vec<(Rect, crate::sprites::SpriteAnimation, (usize, usize, u32))>,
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
impl HudRenderer {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        view: &wgpu::TextureView,
        glint_view: &wgpu::TextureView,
        glint_armor_view: &wgpu::TextureView,
        glint_sampler: &wgpu::Sampler,
        coverage: bool,
    ) -> Result<Self> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon HUD"),
            source: wgpu::ShaderSource::Wgsl(include_str!("hud.wgsl").into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("HUD"),
            ..Default::default()
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("HUD linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("HUD size"),
            contents: bytemuck::bytes_of(&HudUniform::new([1.0; 4], EndPortalFill::default(), 0)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("HUD bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("HUD resources"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(glint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(glint_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(glint_armor_view),
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("HUD layout"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Unorm8x4,3=>Float32,4=>Float32x2,5=>Uint32];
        // `depth`: which comparison to use, and whether the run writes depth.
        let create = |label, blend, fragment_entry, depth: Option<_>| {
            let desc = wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<HudVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                primitive: Default::default(),
                depth_stencil: depth.map(|(compare, write)| wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            };
            let source = wgpu::ShaderSource::Wgsl(include_str!("hud.wgsl").into());
            Pipeline::new(device, &desc, source, coverage).expect("the HUD's coverage")
        };
        let add = GUI_ADD;
        let channel_delta = |label, operation| {
            create(
                label,
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::One,
                        operation,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                },
                "fs_channel_delta",
                None,
            )
        };
        together! { side_by_side(device);
        let pipeline = create("HUD", wgpu::BlendState::ALPHA_BLENDING, "fs_main", None);
        let picture_pipeline = create(
            "HUD picture",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_picture",
            None,
        );
        let depth_pipeline = create(
            "HUD model",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, true)),
        );
        let depth_picture_pipeline = create(
            "HUD standalone model",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_picture",
            Some((wgpu::CompareFunction::LessEqual, true)),
        );
        let depth_overlay_pipeline = create(
            "HUD scene overlay",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, false)),
        );
        let through_walls_overlay_pipeline = create(
            "HUD scene through-walls overlay",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::Always, false)),
        );
        let invert_pipeline = create("HUD crosshair", GUI_INVERT, "fs_crosshair", None);
        let additive_pipeline = create("HUD text highlight", GUI_ADDITIVE, "fs_main", None);
        let alpha_add_pipeline = channel_delta("HUD add channels", wgpu::BlendOperation::Add);
        let alpha_subtract_pipeline = channel_delta(
            "HUD subtract channels",
            wgpu::BlendOperation::ReverseSubtract,
        );
        // RenderPipelines.GLINT tests depth EQUAL and writes none; the faces are
        // the model's own, so LEQUAL passes the same pixels.
        let depth_glint_pipeline = create(
            "HUD model glint",
            wgpu::BlendState {
                color: add,
                alpha: add,
            },
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, false)),
        );
        // RenderPipelines.VIGNETTE: ZERO, ONE_MINUS_SRC_COLOR, ZERO, ONE.
        let vignette_pipeline = create(
            "HUD vignette",
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::OneMinusSrc,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            },
            "fs_vignette",
            None,
        );
        // RenderPipelines.END_PORTAL: opaque.
        let end_portal_pipeline = create(
            "HUD end portal",
            wgpu::BlendState::REPLACE,
            "fs_end_portal",
            None,
        );
        }
        let capacity = 1 << 16;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("HUD vertices"),
            size: capacity * std::mem::size_of::<HudVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            pictures: HashMap::new(),
            pack_sprite_animation: None,
            pack_sprite_upload_failed: false,
            dynamic_groups: HashMap::new(),
            dynamic_missing_group: None,
            atlas_texture: None,
            sprite_animations: Vec::new(),
            gpu_animator: None,
            animate_scratch: animate::AnimateScratch::default(),
            pipeline,
            picture_pipeline,
            invert_pipeline,
            additive_pipeline,
            alpha_add_pipeline,
            alpha_subtract_pipeline,
            depth_pipeline,
            depth_picture_pipeline,
            depth_overlay_pipeline,
            through_walls_overlay_pipeline,
            depth_glint_pipeline,
            vignette_pipeline,
            end_portal_pipeline,
            layout,
            group,
            cit_glint: None,
            uniform,
            buffer,
            format,
            coverage,
            atlas_view: view.clone(),
            pack_text: None,
            pack_text_grayscale: None,
            font_pages: None,
            font_page_sampler: None,
            font_page_generation: 0,
            font_page_groups: Vec::new(),
            pack_gui: None,
            pack_blit: None,
            pack_blit_groups: HashMap::new(),
            pack_item: None,
            item_pictures: Default::default(),
            zoom: 1.0,
        })
    }

    pub(crate) fn pack_model_coverage(&self) -> bool {
        self.coverage
    }
    /// Draw the CIT glint layers of `textures` (the pack's enchantment rules); `None` or no
    /// textures draws none.
    pub fn set_cit_glints(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        textures: Option<&cit_glint::GlintTextures>,
    ) {
        self.cit_glint = textures.and_then(|t| {
            cit_glint::CitGlintPass::new(device, queue, self.format, &self.layout, t, self.coverage)
        });
    }
    /// Install a generation's GUI text programs and its shared font textures.
    pub fn set_text_shaders(
        &mut self,
        device: &wgpu::Device,
        shaders: &crate::gfx::core_text::TextShaders,
    ) {
        let build = |shader: Option<&crate::core_shader::CoreProgram>| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader?,
                self.coverage,
                pack_text::Kind::Text,
                Some(&shaders.modifiers),
            )
        };
        self.pack_text = build(shaders.gui.as_deref());
        self.pack_text_grayscale = build(shaders.gui_grayscale.as_deref());
        self.font_pages.clone_from(&shaders.pages);
        self.font_page_sampler = self
            .font_pages
            .as_ref()
            .map(|_| crate::font::nearest_repeat(device));
        self.font_page_groups.clear();
    }

    pub(crate) fn font_pages(&self) -> Option<&crate::font::FontPages> {
        self.font_pages.as_ref()
    }

    fn prepare_font_groups(&mut self, device: &wgpu::Device) {
        if let (Some(pages), Some(sampler)) = (&self.font_pages, &self.font_page_sampler) {
            let generation = pages.generation();
            if self.font_page_generation != generation {
                self.font_page_groups.clear();
                self.font_page_generation = generation;
            }
            let groups = &mut self.font_page_groups;
            let (color, grayscale) = (&self.pack_text, &self.pack_text_grayscale);
            pages.for_each_view(groups.len(), |kind, view| {
                let pack = match kind {
                    crate::font::PageKind::Color => color,
                    crate::font::PageKind::Grayscale => grayscale,
                };
                groups.push((
                    kind,
                    pack.as_ref()
                        .map(|p| p.texture_group(device, view, sampler)),
                ));
            });
        }
    }
    /// Draw `GuiGraphicsExtractor.fill` and its blend variants with the pack's `core/gui`.
    pub fn set_gui_shader(
        &mut self,
        device: &wgpu::Device,
        shader: Option<&crate::core_shader::CoreProgram>,
    ) {
        self.pack_gui = shader.and_then(|shader| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader,
                self.coverage,
                pack_text::Kind::Fill,
                None,
            )
        });
    }

    /// Draw original GUI textures `HudBatch::pack_blit` records with `shader`, or natively.
    pub fn set_blit_shader(
        &mut self,
        device: &wgpu::Device,
        shader: Option<&crate::core_shader::CoreProgram>,
    ) {
        // The pictures are made again with the new shader's bind groups.
        self.pictures.clear();
        self.pack_blit_groups.clear();
        self.pack_sprite_animation = None;
        self.pack_sprite_upload_failed = false;
        self.item_pictures.clear();
        self.pack_blit = shader.and_then(|shader| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader,
                self.coverage,
                pack_text::Kind::Blit,
                None,
            )
        });
    }
    /// The pictures are made and uploaded again on the next `prepare`: a frame given up
    /// (#13624) dropped their uploads.
    pub fn forget_pictures(&mut self) {
        self.pictures.clear();
        // The discarded encoder also contained any sprite animation updates.
        for (_, _, previous) in &mut self.sprite_animations {
            *previous = (usize::MAX, 0, 0);
        }
        if let Some(animation) = &mut self.pack_sprite_animation {
            for sprite in &mut animation.sprites {
                sprite.previous = None;
            }
        }
    }
    /// Gives back the oversized items' textures: the next `prepare` makes them again.
    pub(crate) fn release_item_pictures(&mut self) {
        self.item_pictures.clear();
    }
    /// Back to the window's scale after a scaled screenshot's frame, drawn or refused. Its
    /// pictures' textures go with it: the next attempt and the window's next frame make
    /// their targets before the HUD is prepared, and need that memory.
    pub(crate) fn end_capture(&mut self) {
        self.zoom = 1.0;
        self.release_item_pictures();
    }
    /// Stage `patches` into the shared atlas texture.
    pub fn upload_patches(
        &self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        patches: &[crate::font::Patch],
    ) {
        if let Some(texture) = &self.atlas_texture {
            for p in patches {
                if p.x.saturating_add(p.width) <= texture.width()
                    && p.y.saturating_add(p.height) <= texture.height()
                {
                    uploads.texture(
                        encoder,
                        wgpu::TexelCopyTextureInfo {
                            texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: p.x,
                                y: p.y,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        p.width,
                        p.height,
                        &p.rgba,
                    );
                }
            }
        }
    }
    /// Before taking a swapchain image or staging uploads, ensure the batch fits. The
    /// buffer itself records capacity, so a failed growth leaves the old size intact.
    #[must_use]
    pub(crate) fn reserve_vertices(&mut self, device: &wgpu::Device, count: usize) -> bool {
        use crate::gfx::frame_targets::{Kind, checked};

        let stride = std::mem::size_of::<HudVertex>() as u64;
        let count = count as u64;
        if count * stride <= self.buffer.size() {
            return true;
        }
        let Some(buffer) = checked(device, Kind::Buffers, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("HUD vertices"),
                size: count.next_power_of_two() * stride,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        }) else {
            return false;
        };
        self.buffer = buffer;
        true
    }

    /// Stage the batch's atlas patches, vertices and uniform before the first pass.
    /// The window reserves space ahead of time so it can skip a frame on allocation failure.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
        size: [u32; 2],
    ) {
        self.prepare_pictures(device, uploads, encoder, batch);
        self.prepare_pack_sprite_animation(uploads, encoder);
        self.prepare_dynamic_textures(device, uploads, encoder, batch);
        self.upload_patches(uploads, encoder, &batch.patches);
        if batch.vertices.is_empty() || size.contains(&0) {
            return;
        }
        self.prepare_font_groups(device);
        assert!(
            self.reserve_vertices(device, batch.vertices.len()),
            "not enough memory for HUD vertices"
        );
        uploads.buffer(
            encoder,
            &self.buffer,
            0,
            bytemuck::cast_slice(&batch.vertices),
        );
        uploads.buffer(
            encoder,
            &self.uniform,
            0,
            bytemuck::bytes_of(&HudUniform::new(
                [
                    size[0] as f32,
                    size[1] as f32,
                    batch.scale * self.zoom,
                    batch.glint_alpha,
                ],
                batch.end_portal,
                batch.glint_colour,
            )),
        );
        for pack in [
            &self.pack_text,
            &self.pack_text_grayscale,
            &self.pack_gui,
            &self.pack_blit,
        ]
        .into_iter()
        .flatten()
        {
            pack.prepare(uploads, encoder, batch, size, batch.scale * self.zoom);
        }
        if let Some(item) = &self.pack_item {
            self.item_pictures.prepare(
                device,
                uploads,
                encoder,
                batch,
                self.zoom,
                item,
                self.pack_blit.as_ref(),
            );
            item.prepare(uploads, encoder, batch, size, batch.scale * self.zoom);
        } else {
            self.item_pictures.clear();
        }
    }
    /// Draw the batch `prepare` staged.
    pub fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        batch: &HudBatch,
        size: [u32; 2],
    ) {
        self.draw_range(
            encoder,
            target,
            None,
            depth,
            batch,
            size,
            0..batch.vertices.len() as u32,
            None,
        );
    }
    /// The prepared vertices and the zoom they are drawn at, for the renderer's region blur.
    pub(crate) fn prepared_vertices(&self) -> (&wgpu::Buffer, f32) {
        (&self.buffer, self.zoom)
    }
    /// Draw part of the prepared batch, preserving its blend/depth runs.
    pub fn draw_range(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        coverage: Option<&wgpu::TextureView>,
        depth: &wgpu::TextureView,
        batch: &HudBatch,
        size: [u32; 2],
        vertices: std::ops::Range<u32>,
        mut timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        if vertices.is_empty() || size.contains(&0) {
            return;
        }
        let mut attachments = [None, None];
        attachments[0] = Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        });
        let attachment_count;
        if let Some(view) = coverage {
            attachments[1] = Some(hud_coverage::attachment(view));
            attachment_count = 2;
        } else {
            attachment_count = 1;
        }
        let runs = batch.runs_in(vertices);
        let mut at = 0;
        while at < runs.len() {
            let (clip, pass_runs) = hud_pass_runs(&runs[at..]);
            let end = at + pass_runs;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("HUD"),
                timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes("HUD")),
                color_attachments: &attachments[..attachment_count],
                depth_stencil_attachment: clip.map(|_| wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.group, &[]);
            pass.set_vertex_buffer(0, self.buffer.slice(..));
            let mut scissor = None;
            if let Some(clip) = clip {
                let [x, y, w, h] = clip.map(|v| (v as f32 * self.zoom) as u32);
                let (x, y) = (x.min(size[0]), y.min(size[1]));
                let (w, h) = (w.min(size[0] - x), h.min(size[1] - y));
                if w == 0 || h == 0 {
                    at = end;
                    continue;
                }
                pass.set_scissor_rect(x, y, w, h);
            }
            for (range, blend) in &runs[at..end] {
                if let Some(bounds) = blend.core_scissor() {
                    let scale = batch.scale * self.zoom;
                    let [x0, y0, x1, y1] = bounds.map(|b| (f32::from_bits(b) * scale) as u32);
                    let (x, y) = (x0.min(size[0]), y0.min(size[1]));
                    let w = x1.min(size[0]).saturating_sub(x);
                    let h = y1.min(size[1]).saturating_sub(y);
                    if w == 0 || h == 0 {
                        continue;
                    }
                    if scissor != Some([x, y, w, h]) {
                        pass.set_scissor_rect(x, y, w, h);
                        scissor = Some([x, y, w, h]);
                    }
                } else if scissor.take().is_some() {
                    pass.set_scissor_rect(0, 0, size[0], size[1]);
                }
                let pipeline = match blend {
                    Blend::Region(_) => continue,
                    Blend::Picture(id) => {
                        self.draw_picture(&mut pass, *id, range.clone(), coverage.is_some());
                        continue;
                    }
                    Blend::DynamicTexture(handle) => {
                        self.draw_dynamic_texture(
                            &mut pass,
                            *handle,
                            range.clone(),
                            self.picture_pipeline.get(coverage.is_some()),
                        );
                        continue;
                    }
                    Blend::DepthDynamicTexture(_, handle, _) => {
                        self.draw_dynamic_texture(
                            &mut pass,
                            *handle,
                            range.clone(),
                            self.depth_picture_pipeline.get(coverage.is_some()),
                        );
                        continue;
                    }
                    Blend::Alpha => &self.pipeline,
                    Blend::Invert => &self.invert_pipeline,
                    Blend::Additive => &self.additive_pipeline,
                    Blend::AlphaAdd => &self.alpha_add_pipeline,
                    Blend::AlphaSubtract => &self.alpha_subtract_pipeline,
                    Blend::Depth(_) | Blend::DepthScene { overlay: None, .. } => {
                        &self.depth_pipeline
                    }
                    Blend::DepthGlint(_) => &self.depth_glint_pipeline,
                    Blend::DepthScene {
                        overlay: Some(OverlayDepth::Tested),
                        ..
                    } => &self.depth_overlay_pipeline,
                    Blend::DepthScene {
                        overlay: Some(OverlayDepth::ThroughWalls),
                        ..
                    } => &self.through_walls_overlay_pipeline,
                    Blend::Vignette => &self.vignette_pipeline,
                    Blend::EndPortal => &self.end_portal_pipeline,
                    Blend::ItemPictureNative(id, _, _)
                        if self.item_pictures.group(*id).is_some() =>
                    {
                        continue;
                    }
                    Blend::ItemModel(material) | Blend::ItemPictureNative(_, material, _) => {
                        if let Some(item) = &self.pack_item {
                            item.draw(&mut pass, range.clone(), *material, coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                            continue;
                        }
                        &self.pipeline
                    }
                    Blend::CitGlint(blend) => {
                        if let Some(cit) = &self.cit_glint {
                            cit.draw(&mut pass, *blend, range.clone(), coverage.is_some());
                        }
                        continue;
                    }
                    Blend::GuiFill(mode, _) => {
                        if let Some(pack) = &self.pack_gui {
                            pack.draw_fill(&mut pass, *mode, range.clone(), coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                            continue;
                        }
                        match mode {
                            GuiFill::Alpha => &self.pipeline,
                            GuiFill::Invert => &self.invert_pipeline,
                            GuiFill::Additive => &self.additive_pipeline,
                        }
                    }
                    Blend::PackBlit(id) | Blend::PackBlitClipped(id, _) => {
                        if let (Some(pack), Some(group)) =
                            (&self.pack_blit, self.pack_blit_groups.get(id))
                        {
                            pack.draw_with(&mut pass, group, range.clone(), coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        continue;
                    }
                    Blend::PackBlitNative(id)
                        if self.pack_blit.is_some() && self.pack_blit_groups.contains_key(id) =>
                    {
                        continue;
                    }
                    Blend::PackBlitNative(_) => &self.pipeline,
                    Blend::ItemPicture(id, _) => {
                        if let (Some(pack), Some(group)) =
                            (&self.pack_blit, self.item_pictures.group(*id))
                        {
                            pack.draw_item_picture(
                                &mut pass,
                                group,
                                range.clone(),
                                coverage.is_some(),
                            );
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        continue;
                    }
                };
                let pipeline = pipeline.get(coverage.is_some());
                if *blend == Blend::Alpha
                    && (self.pack_text.is_some() || self.pack_text_grayscale.is_some())
                {
                    for (part, page) in pack_text::text_runs(&batch.vertices, range.clone()) {
                        let group = page
                            .checked_sub(NATIVE_HUD_TEXT + 1)
                            .and_then(|id| self.font_page_groups.get(id as usize));
                        let text = group.and_then(|(kind, group)| {
                            let pack = match kind {
                                crate::font::PageKind::Color => &self.pack_text,
                                crate::font::PageKind::Grayscale => &self.pack_text_grayscale,
                            };
                            Some((pack.as_ref()?, group.as_ref()?))
                        });
                        if let Some((pack, group)) = text {
                            pack.draw_with(&mut pass, group, part, coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                        } else {
                            pass.set_pipeline(pipeline);
                            pass.draw(part, 0..1);
                        }
                    }
                } else {
                    pass.set_pipeline(pipeline);
                    pass.draw(range.clone(), 0..1);
                }
            }
            at = end;
        }
    }
}

/// The scissor and length of the next pass in an ordered, non-empty run list.
fn hud_pass_runs(runs: &[(std::ops::Range<u32>, Blend)]) -> (Option<[u32; 4]>, usize) {
    let first = runs[0].1;
    let clip = first.depth_clip();
    let count = if clip.is_some() {
        1 + runs[1..]
            .iter()
            .take_while(|(_, next)| first.shares_depth_pass(*next))
            .count()
    } else {
        runs.iter()
            .position(|(_, blend)| blend.depth_clip().is_some())
            .unwrap_or(runs.len())
    };
    (clip, count)
}

#[cfg(test)]
pub(crate) fn test_atlas() -> HudAtlas {
    HudAtlas::build(&ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap()
}

#[cfg(test)]
#[path = "hud/coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn scale_one_filter_keeps_a_row_on_a_cell_boundary() {
        let mut pixels = vec![0; 24 * 24 * 4];
        for x in 0..24 {
            pixels[(24 + x) * 4..(24 + x) * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
        let result = super::resample_rgba(&pixels, 24, 24, 16, 16);
        assert!(result.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
    }
    use super::*;

    #[test]
    fn consecutive_blur_calls_keep_separate_snapshots() {
        let mut hud = HudBatch::scratch([640, 480]);
        hud.blur_region([5.0, 5.0, 40.0, 40.0], 0.0, 5.0);
        hud.blur_region([5.0, 5.0, 40.0, 40.0], 0.0, 5.0);
        assert_eq!(
            hud.blur_regions(0..u32::MAX).collect::<Vec<_>>(),
            [(0..6, 5.0), (6..12, 5.0)]
        );
    }

    #[test]
    fn a_blur_region_is_clipped_and_appended_with_its_corners() {
        let mut hud = HudBatch::scratch([640, 480]);
        hud.blur_region([0.0, 0.0, 40.0, 20.0], 99.0, 5.0);
        let mut other = HudBatch::scratch([640, 480]);
        other.blur_region([0.0, 0.0, 40.0, 20.0], 4.0, 8.0);
        other.clip_since(0, 20.0, 0.0, 40.0, 20.0);
        hud.append(&mut other);
        let regions: Vec<_> = hud.blur_regions(0..u32::MAX).collect();
        assert_eq!(regions, [(0..6, 5.0), (6..12, 8.0)]);
        assert_eq!(hud.vertices[0].depth, 10.0, "the radius fits the height");
        // The cut quad's left edge is at the rectangle's centre.
        let cut = &hud.vertices[6..];
        assert!(
            cut.iter()
                .all(|v| v.pos[0] >= 20.0 && v.glint_uv == [20.0, 10.0])
        );
        assert!(cut.iter().all(|v| v.uv[0] == v.pos[0] - 20.0));
    }

    #[test]
    fn an_appended_batch_keeps_its_scenes_apart() {
        let clip = [0, 0, 64, 64];
        let scene = |pass| Blend::DepthScene {
            clip,
            pass,
            overlay: None,
        };
        let mut hud = HudBatch::scratch([64, 64]);
        hud.next_scene_pass = 2;
        hud.blends.push((0..1, scene(0)));
        hud.blends.push((1..2, scene(1)));
        let mut draw = HudBatch::scratch([64, 64]);
        draw.blends.push((0..1, scene(0)));
        hud.append(&mut draw);
        let passes: Vec<u32> = hud
            .blends
            .iter()
            .filter_map(|(_, blend)| match blend {
                Blend::DepthScene { pass, .. } => Some(*pass),
                _ => None,
            })
            .collect();
        assert_eq!(passes, [0, 1, 2]);
        // The counter moves on, so a scene drawn after the merge is distinct too.
        assert_eq!(hud.next_scene_pass, 3);
    }
    #[test]
    fn scratch_batch_ignores_view_settings() {
        let batch = HudBatch::scratch([960, 720]);
        let expected = horizon_client_input::window::GuiSize::new([960, 720], 0, false);
        assert_eq!(batch.scale, expected.scale as f32);
        assert_eq!([batch.width, batch.height], expected.size.map(|v| v as f32));
    }
    #[test]
    fn scaled_text_grows_from_its_top_left_and_a_bad_scale_draws_nothing() {
        let atlas = test_atlas();
        let text = crate::text::Text::literal("FPS: 60");
        let bounds = |batch: &HudBatch| {
            batch.vertices.iter().fold(
                [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ],
                |[a, b, c, d], v| {
                    [
                        a.min(v.pos[0]),
                        b.min(v.pos[1]),
                        c.max(v.pos[0]),
                        d.max(v.pos[1]),
                    ]
                },
            )
        };
        let mut plain = HudBatch::scratch([320, 240]);
        let width = plain.text_styled(&atlas, &text, 10.0, 20.0, u32::MAX, true);
        assert!(!plain.vertices.is_empty());
        assert!(width > 0.0);
        // Scale 1.0 is the unscaled draw, vertex for vertex.
        let mut same = HudBatch::scratch([320, 240]);
        let same_width = same.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, 1.0);
        assert_eq!(same_width, width);
        assert_eq!(
            same.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
            plain.vertices.iter().map(|v| v.pos).collect::<Vec<_>>()
        );
        // Scale 2.0 doubles every offset from (10, 20), shadow included, and
        // the returned width.
        let mut big = HudBatch::scratch([320, 240]);
        let big_width = big.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, 2.0);
        assert_eq!(big_width, width * 2.0);
        assert_eq!(big.vertices.len(), plain.vertices.len());
        let [x0, y0, x1, y1] = bounds(&plain);
        assert_eq!(
            bounds(&big),
            [
                10.0 + (x0 - 10.0) * 2.0,
                20.0 + (y0 - 20.0) * 2.0,
                10.0 + (x1 - 10.0) * 2.0,
                20.0 + (y1 - 20.0) * 2.0,
            ]
        );
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut batch = HudBatch::scratch([320, 240]);
            assert_eq!(
                batch.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, scale),
                0.0,
                "scale {scale}"
            );
            assert!(batch.vertices.is_empty(), "scale {scale}");
        }
    }
    #[test]
    fn animated_texture_metadata_ignores_trailing_pack_signature() {
        let meta = r#"{"animation":{"frametime":2,"width":2,"height":2}}
// High Contrast pack signature"#;
        let animation = animation_of(Some(meta)).expect("the first JSON value is metadata");
        assert_eq!(animation.frame_size(8, 4), [2, 2]);
        let pixels = (0..8 * 4).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let (_, height, first) = first_frame((8, 4, pixels), Some(&animation));
        assert_eq!(height, 2);
        assert_eq!(first.len(), 2 * 2 * 4);
    }

    #[test]
    fn object_skin_revision_tracks_changes_and_capacity_clear() {
        let mut atlas = HudAtlas::boot();
        atlas.set_object_skin("name:player".into(), "skins/server".into());
        let revision = atlas.object_skins_revision;
        atlas.set_object_skin("name:player".into(), "skins/server".into());
        assert_eq!(atlas.object_skins_revision, revision);
        atlas.set_object_skin("name:player".into(), "skins/inline".into());
        assert_ne!(atlas.object_skins_revision, revision);
        for i in 1..1024 {
            atlas.set_object_skin(format!("name:{i}"), "skins/server".into());
        }
        let revision = atlas.object_skins_revision;
        atlas.set_object_skin("name:overflow".into(), "skins/server".into());
        assert_ne!(atlas.object_skins_revision, revision);
        assert_eq!(atlas.object_skins.len(), 1);
        let revision = atlas.object_skins_revision;
        atlas.clear_object_skins();
        assert_ne!(atlas.object_skins_revision, revision);
        assert!(atlas.object_skins.is_empty());
    }

    /// The mod image slot and the dynamic texture page are paid only by a game with a client
    /// mod loaded; no sprite name reaches the page.
    #[test]
    fn the_mod_image_slot_exists_only_when_a_mod_is_loaded() {
        let root = Path::new("/nonexistent/horizon-test-assets");
        let plain = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        assert!(!plain.sprites.contains_key(MOD_IMAGE_SPRITE));
        let with_mod = HudAtlas::build_over_with_image(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
            true,
        )
        .unwrap();
        assert!(with_mod.sprites.contains_key(MOD_IMAGE_SPRITE));
    }

    #[test]
    fn dumping_the_atlas_writes_its_pixels_and_sprite_rects() {
        let root = std::env::temp_dir().join("horizon-atlas-dump-test");
        let _ = fs::remove_dir_all(&root);
        let pixels: Vec<u8> = (0..4u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let rect = |u0: f32, v0: f32| Rect {
            u0,
            v0,
            u1: u0 + 0.5,
            v1: v0 + 0.5,
            w: 8,
            h: 8,
        };
        let sprites = HashMap::from([
            ("particle/smoke".to_string(), rect(0.5, 0.0)),
            ("gui/sprites/bars/experience".to_string(), rect(0.0, 0.5)),
        ]);
        let path = dump_atlas(
            &root,
            "minecraft_textures_atlas_gui",
            2,
            2,
            &pixels,
            &sprites,
        )
        .expect("the dump writes");
        assert_eq!(path, root.join("minecraft_textures_atlas_gui.png"));
        let written = fs::read(&path).expect("the PNG is there");
        let (width, height, rgba) = decode_bytes(&written).expect("the PNG decodes");
        assert_eq!((width, height), (2, 2));
        assert_eq!(rgba, pixels);
        // Sorted by sprite name, rects in texels, as `dumpSpriteNames` writes them.
        let mut expected = String::from("gui/sprites/bars/experience\tx=0\ty=1\tw=1\th=1\n");
        expected.push_str("particle/smoke\tx=1\ty=0\tw=1\th=1\n");
        assert_eq!(
            fs::read_to_string(root.join("minecraft_textures_atlas_gui.txt")).unwrap(),
            expected
        );
        // A build with no texels in hand writes no file at all.
        let empty = dump_atlas(&root, "empty", 2, 2, &[], &sprites);
        assert!(empty.is_err());
        assert!(!root.join("empty.png").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn image_formats_are_told_apart_by_their_leading_bytes() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        assert!(matches!(ImageFormat::sniff(&png), Some(ImageFormat::Png)));
        // RIFF with a WEBP tag at byte 8; RIFF alone is not enough (WAV is
        // RIFF too).
        let mut webp = b"RIFF    WEBPVP8 ".to_vec();
        assert!(matches!(ImageFormat::sniff(&webp), Some(ImageFormat::WebP)));
        webp[8..12].copy_from_slice(b"WAVE");
        assert!(ImageFormat::sniff(&webp).is_none());
        assert!(matches!(
            ImageFormat::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageFormat::Jpeg)
        ));
        // Too short to be any of them, and plainly something else.
        assert!(ImageFormat::sniff(b"RIFF").is_none());
        assert!(ImageFormat::sniff(b"").is_none());
        assert!(ImageFormat::sniff(b"<html>").is_none());
    }

    #[test]
    fn a_fetched_image_may_not_claim_more_than_4096_squared() {
        assert!(check_fetched_size(4096, 4096).is_ok());
        assert!(check_fetched_size(4097, 4096).is_err());
        assert!(check_fetched_size(16_383, 16_383).is_err());
    }

    fn rgba_encoder<W: std::io::Write>(
        out: W,
        width: u32,
        height: u32,
    ) -> png::Encoder<'static, W> {
        let mut encoder = png::Encoder::new(out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
    }

    fn encoded_rgba(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut encoded = Vec::new();
        let mut writer = rgba_encoder(&mut encoded, width, height)
            .write_header()
            .unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        encoded
    }

    /// A fetched PNG is refused by the size its own header claims, before the
    /// reader makes the pixel buffer: a few hundred bytes of payload would
    /// otherwise ask for 64 MiB or much more.
    #[test]
    fn a_fetched_png_is_refused_by_the_size_its_header_claims() {
        let mut encoded = encoded_rgba(2, 2, &[7; 16]);
        assert!(matches!(
            ImageFormat::sniff(&encoded),
            Some(ImageFormat::Png)
        ));
        assert_eq!(
            decode_image_bytes(&encoded).expect("a small PNG decodes").0,
            2
        );

        // The same image, its IHDR claiming one pixel row past the limit: the
        // CRC is ignored on purpose, so this stands in for a hostile header.
        let ihdr = encoded.windows(4).position(|w| w == b"IHDR").expect("IHDR");
        encoded[ihdr + 4..ihdr + 8].copy_from_slice(&4097u32.to_be_bytes());
        encoded[ihdr + 8..ihdr + 12].copy_from_slice(&4096u32.to_be_bytes());
        let refused = decode_image_bytes(&encoded).expect_err("the size is refused");
        assert!(
            refused.to_string().contains("too large to decode"),
            "{refused}"
        );
    }

    /// Only the network path reads WebP and JPEG: a resource pack's texture
    /// stays PNG-only, as vanilla's `NativeImage.read` is.
    #[test]
    fn decode_bytes_stays_png_only() {
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10];
        assert!(decode_bytes(&jpeg).is_err());
        let webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ";
        assert!(decode_bytes(webp).is_err());
    }

    /// A pack PNG of a few dozen bytes whose header claims one row more than a full atlas would
    /// make the decoder reserve 1 GiB; it is refused from its header, with nothing reserved.
    #[test]
    fn decode_bytes_refuses_a_png_claiming_a_huge_size() {
        let error = decode_bytes(&claimed_size_png(16_385, 16_384)).unwrap_err();
        assert!(
            error.to_string().contains("16385x16384 PNG is larger"),
            "{error}"
        );
    }

    #[test]
    fn png_sizes_are_bounded_by_a_full_atlas() {
        let texels = MAX_ATLAS_SIZE * MAX_ATLAS_SIZE;
        assert_eq!(check_png_size(MAX_ATLAS_SIZE, MAX_ATLAS_SIZE), Ok(()));
        assert_eq!(check_png_size(16, texels / 16), Ok(()));
        assert_eq!(check_png_size(texels, 1), Ok(()));
        assert!(check_png_size(MAX_ATLAS_SIZE + 1, MAX_ATLAS_SIZE).is_err());
        assert!(check_png_size(texels + 1, 1).is_err());
        assert!(check_png_size(u32::MAX, u32::MAX).is_err());
    }

    /// A strip of 16x16 frames longer than any texture side holds about 2 MiB and loads.
    #[test]
    fn decode_bytes_reads_a_strip_longer_than_any_texture_side() {
        let height = crate::atlas_sources::MAX_SPRITE_SIDE as u32 + 16;
        let (width, read_height, rgba) = decode_bytes(&grey_png(16, height)).unwrap();
        assert_eq!((width, read_height), (16, height));
        assert_eq!(rgba.len(), 16 * height as usize * 4);
        assert_eq!(rgba[..4], [128, 128, 128, 255]);
    }

    /// A HUD sprite's first frame whose square no atlas holds keeps the whole image, as frame
    /// metadata that doesn't fit does; an ordinary strip gives its first square frame.
    #[test]
    fn a_first_frame_too_large_to_square_keeps_the_image() {
        let wide = AnimationMetadata::from_json(r#"{"width":16385,"height":1}"#).unwrap();
        let image = (16_385, 2, vec![7; 16_385 * 2 * 4]);
        let (w, h, pixels) = first_frame(image, Some(&wide));
        assert_eq!((w, h, pixels.len()), (16_385, 2, 16_385 * 2 * 4));
        let strip = AnimationMetadata::from_json("{}").unwrap();
        let (w, h, pixels) = first_frame((16, 32, vec![7; 16 * 32 * 4]), Some(&strip));
        assert_eq!((w, h, pixels.len()), (16, 16, 16 * 16 * 4));
    }

    #[test]
    fn decode_bytes_ignores_crc_checksum_error() {
        let mut encoded = encoded_rgba(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        let idat_pos = encoded
            .windows(4)
            .position(|w| w == b"IDAT")
            .expect("IDAT chunk");
        let len = u32::from_be_bytes([
            encoded[idat_pos - 4],
            encoded[idat_pos - 3],
            encoded[idat_pos - 2],
            encoded[idat_pos - 1],
        ]) as usize;
        let crc_pos = idat_pos + 4 + len;
        encoded[crc_pos] ^= 0xFF;

        let (w, h, rgba) = decode_bytes(&encoded).expect("should decode despite bad CRC");
        assert_eq!(w, 2);
        assert_eq!(h, 2);
        assert_eq!(rgba.len(), 16);
    }

    #[test]
    fn decode_bytes_ignores_a_bad_ihdr_checksum() {
        let mut encoded = encoded_rgba(2, 2, &[7; 16]);
        // The IHDR chunk's CRC is the 4 bytes after its 13 data bytes.
        let ihdr = encoded.windows(4).position(|w| w == b"IHDR").unwrap();
        encoded[ihdr + 4 + 13] ^= 0xFF;
        let (w, h, rgba) = decode_bytes(&encoded).expect("a bad IHDR CRC decodes, as stb_image's");
        assert_eq!((w, h, rgba.len()), (2, 2, 16));
    }

    /// `clip_since` as it was: every quad taken out, and what is kept of each put back.
    fn clip_by_copy(batch: &mut HudBatch, start: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
        let quads: Vec<[HudVertex; 6]> = batch.vertices[start..].as_chunks::<6>().0.to_vec();
        batch.vertices.truncate(start);
        let mut moved = Vec::new();
        for q in quads {
            moved.push(batch.vertices.len() as u32);
            let corners = [q[0], q[1], q[2], q[5]];
            let (mut x_lo, mut x_hi) = (f32::INFINITY, f32::NEG_INFINITY);
            let (mut y_lo, mut y_hi) = (f32::INFINITY, f32::NEG_INFINITY);
            for v in &corners {
                x_lo = x_lo.min(v.pos[0]);
                x_hi = x_hi.max(v.pos[0]);
                y_lo = y_lo.min(v.pos[1]);
                y_hi = y_hi.max(v.pos[1]);
            }
            let find = |x: f32, y: f32| corners.iter().find(|v| v.pos == [x, y]).copied();
            let rect = (
                find(x_lo, y_lo),
                find(x_hi, y_lo),
                find(x_hi, y_hi),
                find(x_lo, y_hi),
            );
            let (Some(tl), Some(tr), Some(br), Some(bl)) = rect else {
                for tri in [[q[0], q[1], q[2]], [q[3], q[4], q[5]]] {
                    let area = (tri[1].pos[0] - tri[0].pos[0]) * (tri[2].pos[1] - tri[0].pos[1])
                        - (tri[2].pos[0] - tri[0].pos[0]) * (tri[1].pos[1] - tri[0].pos[1]);
                    if area == 0.0 {
                        continue;
                    }
                    let mut poly = tri.to_vec();
                    for (axis, limit, keep_below) in
                        [(0, x0, false), (0, x1, true), (1, y0, false), (1, y1, true)]
                    {
                        poly = clip_polygon(&poly, axis, limit, keep_below);
                    }
                    for i in 1..poly.len().saturating_sub(1) {
                        let (a, b, c) = (poly[0], poly[i], poly[i + 1]);
                        batch.vertices.extend_from_slice(&[a, b, c, a, c, c]);
                    }
                }
                continue;
            };
            let (cx0, cy0) = (x_lo.max(x0), y_lo.max(y0));
            let (cx1, cy1) = (x_hi.min(x1), y_hi.min(y1));
            if cx0 >= cx1 || cy0 >= cy1 {
                continue;
            }
            let t = |p: f32, lo: f32, hi: f32| if hi == lo { 0.0 } else { (p - lo) / (hi - lo) };
            let corner = |x, y| {
                clip_corner::clip_corner(
                    [tl, tr, br, bl],
                    [x, y],
                    [t(x, x_lo, x_hi), t(y, y_lo, y_hi)],
                )
            };
            let c = [
                corner(cx0, cy0),
                corner(cx1, cy0),
                corner(cx1, cy1),
                corner(cx0, cy1),
            ];
            batch.vertices.extend([0, 1, 2, 0, 2, 3].map(|i| c[i]));
        }
        moved.push(batch.vertices.len() as u32);
        let at = |v: u32| moved[((v as usize).saturating_sub(start) / 6).min(moved.len() - 1)];
        for (range, _) in &mut batch.blends {
            if range.start as usize >= start {
                *range = at(range.start)..at(range.end);
            }
        }
        batch.blends.retain(|(range, _)| !range.is_empty());
    }

    #[test]
    fn a_clip_in_place_is_the_clip_by_copy() {
        let mut seed = 0x2545_f491_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f32 / (1u64 << 53) as f32
        };
        let vertex = |x: f32, y: f32, color: u32| HudVertex {
            pos: [x, y],
            uv: [x / 64.0, y / 64.0],
            color,
            depth: 0.0,
            glint_uv: [0.0, 0.0],
            cit_tint: u32::MAX,
            text: 0,
        };
        for case in 0..80 {
            let mut batch = HudBatch::scratch([854, 480]);
            let start = (next() * 3.0) as usize * 6;
            for _ in 0..start {
                batch.vertices.push(vertex(-500.0, -500.0, 1));
            }
            let quads = 1 + (next() * 24.0) as usize;
            for i in 0..quads {
                let (x, y) = (next() * 120.0 - 10.0, next() * 120.0 - 10.0);
                let (w, h) = (next() * 40.0 + 1.0, next() * 40.0 + 1.0);
                let color = i as u32;
                let c = [
                    vertex(x, y, color),
                    vertex(x + w, y, color),
                    vertex(x + w, y + h, color),
                    vertex(x, y + h, color),
                ];
                let q = [0, 1, 2, 0, 2, 3].map(|k| c[k]);
                batch.vertices.extend_from_slice(&q);
            }
            let len = batch.vertices.len() as u32;
            batch.blends.push((start as u32..len, Blend::Alpha));
            let mut by_copy = HudBatch::scratch([854, 480]);
            by_copy.vertices = batch.vertices.clone();
            by_copy.blends = batch.blends.clone();
            batch.clip_since(start, 10.0, 10.0, 80.0, 80.0);
            clip_by_copy(&mut by_copy, start, 10.0, 10.0, 80.0, 80.0);
            let bytes = |b: &HudBatch| bytemuck::cast_slice::<HudVertex, u8>(&b.vertices).to_vec();
            assert!(bytes(&batch) == bytes(&by_copy), "case {case}: vertices");
            assert_eq!(batch.blends, by_copy.blends, "case {case}: blends");
        }
    }

    #[test]
    fn clipping_growth_keeps_following_quads_and_their_blends() {
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let outside = [[20.0, 1.0], [22.0, 1.0], [22.0, 3.0], [20.0, 3.0]];
        let inside = [[10.0, 1.0], [12.0, 1.0], [12.0, 3.0], [10.0, 3.0]];
        let triangle = [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]];
        for discard_first in [false, true] {
            let mut batch = HudBatch::scratch([320, 240]);
            let mut draw = |corners, color, blend| {
                let start = batch.vertices.len();
                batch.quad(corners, uv, color);
                batch.blend_since(start, blend);
            };
            // The cut triangle emits 12 vertices. A discarded first quad leaves six slots
            // for its growth, otherwise clipping must move the unread quads out of the way.
            if discard_first {
                draw(outside, 0xff00_00ff, Blend::Picture(1));
            }
            draw(triangle, 0xff00_ff00, Blend::Additive);
            draw(inside, 0xff00_ffff, Blend::Invert);
            draw(outside, 0xffff_0000, Blend::Picture(2));

            let mut by_copy = HudBatch::scratch([320, 240]);
            by_copy.vertices = batch.vertices.clone();
            by_copy.blends = batch.blends.clone();
            batch.clip_since(0, -1.0, -1.0, 17.0, 4.0);
            clip_by_copy(&mut by_copy, 0, -1.0, -1.0, 17.0, 4.0);
            assert_eq!(
                bytemuck::cast_slice::<HudVertex, u8>(&batch.vertices),
                bytemuck::cast_slice::<HudVertex, u8>(&by_copy.vertices),
                "discard_first={discard_first}"
            );
            assert_eq!(
                batch.blends, by_copy.blends,
                "discard_first={discard_first}"
            );
            assert_eq!(batch.vertices.len(), 18);
            assert_eq!(
                batch.blends,
                [(0..12, Blend::Additive), (12..18, Blend::Invert)]
            );
        }
    }

    #[test]
    fn clipping_in_place_preserves_every_vertex_inside_the_clip() {
        const QUADS: usize = 4000;
        let vertex = |x: f32, y: f32| HudVertex {
            pos: [x, y],
            uv: [0.0, 0.0],
            color: 1,
            depth: 0.0,
            glint_uv: [0.0, 0.0],
            cit_tint: u32::MAX,
            text: 0,
        };
        let fill = || {
            let mut batch = HudBatch::scratch([854, 480]);
            for i in 0..QUADS {
                let x = (i % 80) as f32;
                let y = (i / 80) as f32;
                let c = [
                    vertex(x, y),
                    vertex(x + 0.5, y),
                    vertex(x + 0.5, y + 0.5),
                    vertex(x, y + 0.5),
                ];
                batch.vertices.extend([0, 1, 2, 0, 2, 3].map(|k| c[k]));
            }
            batch
        };
        let bytes = |b: &HudBatch| bytemuck::cast_slice::<HudVertex, u8>(&b.vertices).to_vec();
        let mut left = fill();
        let mut right = fill();
        left.clip_since(0, 0.0, 0.0, 100.0, 100.0);
        clip_by_copy(&mut right, 0, 0.0, 0.0, 100.0, 100.0);
        assert_eq!(bytes(&left), bytes(&right));
        assert_eq!(left.vertices.len(), QUADS * 6);
    }

    #[test]
    fn clip_since_keeps_the_visible_part_of_a_straddling_triangle() {
        let mut batch = HudBatch::scratch([320, 240]);
        let start = batch.vertices.len();
        // A right triangle (a quad `a, b, c, c`) whose centre lies outside the rect.
        batch.quad(
            [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]],
            [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.0, 1.0]],
            u32::MAX,
        );
        batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
        assert!(!batch.vertices.is_empty());
        assert!(batch.vertices.iter().all(|v| v.pos[1] <= 4.0));
        let area: f32 = batch
            .vertices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                ((t[1].pos[0] - t[0].pos[0]) * (t[2].pos[1] - t[0].pos[1])
                    - (t[2].pos[0] - t[0].pos[0]) * (t[1].pos[1] - t[0].pos[1]))
                    .abs()
                    / 2.0
            })
            .sum();
        // Rows 0..4 of the triangle: 16 * 16 / 2 - 12 * 12 / 2.
        assert!((area - 56.0).abs() < 1e-3, "{area}");
    }

    #[test]
    fn clip_since_moves_blend_ranges_with_their_vertices() {
        let mut batch = HudBatch::scratch([320, 240]);
        let start = batch.vertices.len();
        let tri = |batch: &mut HudBatch, y: f32| {
            batch.quad(
                [[0.0, y], [8.0, y], [0.0, y + 8.0], [0.0, y + 8.0]],
                [[0.0; 2]; 4],
                u32::MAX,
            );
        };
        tri(&mut batch, 100.0); // outside, dropped
        let foil = batch.vertices.len();
        tri(&mut batch, 0.0); // straddles the bottom edge
        batch.blend_since(foil, Blend::Additive);
        batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
        assert_eq!(
            batch.blends,
            [(0..batch.vertices.len() as u32, Blend::Additive)]
        );
    }

    #[test]
    fn clip_since_keeps_the_depth_of_an_item_or_scene_face() {
        let mut batch = HudBatch::scratch([320, 240]);
        let start = batch.vertices.len();
        // Two axis-aligned model faces at different depths, as an item model or a
        // `draw_scene` picture leaves them after `depth_since`.
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        batch.quad_3d(
            [
                [0.0, 0.0, 1.0],
                [8.0, 0.0, 1.0],
                [8.0, 8.0, 1.0],
                [0.0, 8.0, 1.0],
            ],
            uv,
            u32::MAX,
        );
        batch.quad_3d(
            [
                [2.0, 2.0, 3.0],
                [6.0, 2.0, 3.0],
                [6.0, 6.0, 5.0],
                [2.0, 6.0, 5.0],
            ],
            uv,
            u32::MAX,
        );
        batch.depth_since(start, [0.0, 0.0, 320.0, 240.0]);
        let before = batch.vertices.clone();
        assert!(before.iter().any(|v| v.depth > 0.0));
        // A clip containing both faces leaves every attribute as it was.
        batch.clip_since(start, 0.0, 0.0, 16.0, 16.0);
        assert_eq!(batch.vertices.len(), before.len());
        for (v, w) in batch.vertices.iter().zip(&before) {
            assert_eq!((v.pos, v.color, v.text), (w.pos, w.color, w.text));
            let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
            assert!(near(v.depth, w.depth), "depth {} vs {}", v.depth, w.depth);
            assert!(near(v.uv[0], w.uv[0]) && near(v.uv[1], w.uv[1]));
        }
        // A clip cutting the sloped face keeps its depth across the cut.
        batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
        let sloped: Vec<_> = batch.vertices[6..]
            .iter()
            .map(|v| (v.pos[1], v.depth))
            .collect();
        let at = |y: f32| before[6..].iter().find(|v| v.pos[1] == y).unwrap().depth;
        for (y, depth) in sloped {
            let want = at(2.0) + (at(6.0) - at(2.0)) * (y - 2.0) / 4.0;
            assert!((depth - want).abs() < 1e-6, "y {y}: {depth} vs {want}");
        }
    }

    /// Write a PNG `width x height` whose `frames` stacked rows are solid
    /// colours, then its mcmeta beside it.
    fn write_strip(path: &Path, width: u32, height: u32, frames: &[[u8; 4]], mcmeta: Option<&str>) {
        let file = std::io::BufWriter::new(fs::File::create(path).unwrap());
        let encoder = rgba_encoder(file, width, height);
        let mut writer = encoder.write_header().unwrap();
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for frame in frames {
            let rows = height / frames.len() as u32;
            pixels.extend((0..width * rows).flat_map(|_| *frame));
        }
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        if let Some(mcmeta) = mcmeta {
            let meta = path.with_extension("png.mcmeta");
            fs::write(meta, mcmeta).unwrap();
        }
    }
    /// A resource root holding one animated block texture: a strip of two
    /// 16x16 frames, red then blue, whose mcmeta starts on the blue one.
    /// Each call gets its own folder: tests run side by side, and one adds
    /// a strip of its own that another would otherwise find.
    fn animated_root() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-anim-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let block = root.join("assets/minecraft/textures/block");
        fs::create_dir_all(&block).unwrap();
        write_strip(
            &block.join("test_anim.png"),
            16,
            32,
            &[[255, 0, 0, 255], [0, 0, 255, 255]],
            Some(r#"{"animation": {"frames": [1, 0]}}"#),
        );
        root
    }
    fn texel_at(atlas: &HudAtlas, rect: Rect, x: u32, y: u32) -> [u8; 4] {
        let px = (rect.u0 * atlas.width as f32).round() as u32 + x;
        let py = (rect.v0 * atlas.height as f32).round() as u32 + y;
        let at = ((py * atlas.width + px) * 4) as usize;
        atlas.pixels[at..at + 4].try_into().unwrap()
    }
    #[test]
    fn a_jar_builds_the_gui_atlas_fonts_cit_trims_and_shaders_without_unpacking() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("horizon-gui-archive-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let jar = root.join("gui.jar");
        let mut writer = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        let mut add = |name: &str, bytes: &[u8]| {
            writer
                .start_file(
                    name,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(bytes).unwrap();
        };
        for (name, bytes) in [
            ("horizon-mod-content.json", br#"["demo"]"#.as_slice()),
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"space","advances":{"A":7}}]}"#),
            ("assets/minecraft/atlases/items.json", br#"{"sources":[{"type":"single","resource":"demo:item/custom","sprite":"demo:renamed"}]}"#),
            ("assets/minecraft/optifine/cit/tool.properties", b"items=stick\ntexture=./custom\n"),
            ("data/demo/trim_pattern/nested/test.json", br#"{"asset_id":"demo:custom"}"#),
            ("data/demo/trim_material/blue.json", br#"{"palette_id":"demo:trim/blue"}"#),
            ("assets/demo/textures/trims/entity/humanoid/custom.png.mcmeta", br#"{"palette":{"base_palette":"demo:trim/base"}}"#),
            ("assets/minecraft/shaders/core/text.vsh", b"#version 330\n#moj_import <demo:gui.glsl>\nin vec3 Position;\nin vec4 Color;\nin vec2 UV0;\nout vec4 color;\nvoid main(){color=Color;gl_Position=vec4(Position*GUI_SCALE,1.0);}\n"),
            ("assets/minecraft/shaders/core/text.fsh", b"#version 330\nin vec4 color;\nout vec4 fragColor;\nvoid main(){fragColor=color;}\n"),
            ("assets/demo/shaders/include/gui.glsl", b"const float GUI_SCALE=1.0;\n"),
        ] {
            add(name, bytes);
        }
        for (name, w, h, color) in [
            (
                "assets/demo/textures/item/custom.png",
                4,
                4,
                [10, 20, 30, 255],
            ),
            (
                "assets/demo/textures/gui/widget.png",
                4,
                4,
                [20, 30, 40, 255],
            ),
            (
                "assets/demo/textures/entity/machine/cog.png",
                4,
                4,
                [30, 40, 50, 255],
            ),
            (
                "assets/minecraft/optifine/cit/custom.png",
                4,
                4,
                [40, 50, 60, 255],
            ),
            (
                "assets/demo/textures/trims/entity/humanoid/custom.png",
                128,
                64,
                [1, 2, 3, 255],
            ),
            (
                "assets/demo/textures/palettes/trim/base.png",
                1,
                1,
                [1, 2, 3, 255],
            ),
            (
                "assets/demo/textures/palettes/trim/blue.png",
                1,
                1,
                [9, 8, 7, 255],
            ),
        ] {
            let mut bytes = Vec::new();
            {
                let encoder = rgba_encoder(&mut bytes, w, h);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&color.repeat((w * h) as usize))
                    .unwrap();
            }
            add(name, &bytes);
        }
        writer.finish().unwrap();
        let source = ResourceSource::archive(&jar).unwrap();
        let atlas = HudAtlas::build_over(&source, &ResourceSource::default()).unwrap();
        for (name, color) in [
            ("demo:renamed", [10, 20, 30, 255]),
            ("demo:gui/widget", [20, 30, 40, 255]),
            ("demo:entity/machine/cog", [30, 40, 50, 255]),
            (
                "horizon_cit:minecraft/optifine/cit/custom",
                [40, 50, 60, 255],
            ),
        ] {
            assert_eq!(texel_at(&atlas, atlas.sprites[name], 0, 0), color, "{name}");
        }
        assert_eq!(atlas.font.glyph('A').advance, 7.0);
        assert_eq!(
            (
                atlas.sprites["horizon/trim0"].w,
                atlas.sprites["horizon/trim0"].h
            ),
            (128, 64)
        );
        assert!(
            atlas.text_shaders.gui.is_some(),
            "the archive shader and its include translate"
        );
        let registry = crate::trims::TrimRegistry::load(&source);
        let trim = crate::trims::TrimTexture::resolve(
            &registry,
            &[],
            "demo:blue",
            "demo:nested/test",
            "humanoid",
        )
        .unwrap();
        let (w, h, pixels) = trim.generate(&source).unwrap();
        assert_eq!((w, h), (128, 64));
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [9, 8, 7, 255])
        );
        assert!(!root.join("assets").exists());
        assert!(!root.join("data").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        drop((atlas, source));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn content_mod_entity_textures_pack_under_their_namespace() {
        let root = std::env::temp_dir().join(format!("horizon-atlas-equip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let equipment = root.join("assets/gems/textures/entity/equipment/humanoid");
        fs::create_dir_all(&equipment).unwrap();
        write_strip(
            &equipment.join("ruby.png"),
            64,
            32,
            &[[200, 0, 0, 255]],
            None,
        );
        let other = root.join("assets/gems/textures/item");
        fs::create_dir_all(&other).unwrap();
        write_strip(&other.join("ruby.png"), 16, 16, &[[0, 200, 0, 255]], None);
        fs::write(
            root.join(horizon_items::content_namespaces::MARKER),
            br#"["gems"]"#,
        )
        .unwrap();
        // A block entity's texture, for a native mod's renderer.
        let machine = root.join("assets/gems/textures/entity/machine");
        fs::create_dir_all(&machine).unwrap();
        write_strip(&machine.join("cog.png"), 32, 32, &[[0, 0, 200, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites["gems:entity/equipment/humanoid/ruby"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [200, 0, 0, 255]);
        let rect = atlas.sprites["gems:entity/machine/cog"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (32, 32));
        assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
        // Only entity textures: the mods' others reach the atlas through atlas definitions.
        assert!(!atlas.sprites.contains_key("gems:item/ruby"));
        fs::remove_dir_all(&root).unwrap();
    }
    /// Large particle and GUI sprites keep their full dimensions and pixels.
    #[test]
    fn large_particle_and_gui_sprites_pack_at_full_size() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-big-particle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let rays = root.join("assets/mypack/textures/particle/light_rays");
        fs::create_dir_all(&rays).unwrap();
        write_strip(
            &rays.join("02.png"),
            1024,
            1024,
            &[[250, 240, 200, 255]],
            None,
        );
        let gui = root.join("assets/minecraft/textures/gui");
        fs::create_dir_all(&gui).unwrap();
        write_strip(&gui.join("huge.png"), 2048, 64, &[[1, 2, 3, 255]], None);
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let rect = atlas.sprites["mypack:particle/light_rays/02"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (1024, 1024));
        assert_eq!(texel_at(&atlas, rect, 512, 512), [250, 240, 200, 255]);
        let rect = atlas.sprites["gui/huge"];
        assert_eq!((rect.w, rect.h), (2048, 64));
        assert_eq!(rect.texels((atlas.width, atlas.height)), (2048, 64));
        assert_eq!(texel_at(&atlas, rect, 2047, 63), [1, 2, 3, 255]);
        fs::remove_dir_all(&root).unwrap();
    }
    /// Core entity shaders find a texture's sampler by its place in the atlas, so a repeat
    /// with a `clamp` of its own can't stand at the plain one's.
    #[test]
    fn a_repeat_shares_its_place_unless_it_is_sampled_another_way() {
        let temp = tempfile::tempdir().unwrap();
        let defaults = temp.path().join("defaults");
        let pack = temp.path().join("pack");
        let gui = pack.join("assets/minecraft/textures/gui");
        fs::create_dir_all(&gui).unwrap();
        for name in ["plain", "repeat", "clamped"] {
            let file = gui.join(format!("{name}.png"));
            write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
        }
        let meta = r#"{"texture":{"clamp":true}}"#;
        fs::write(gui.join("clamped.png.mcmeta"), meta).unwrap();
        write_png(&defaults, "gui/panel", 16, 16);
        let atlas = HudAtlas::build_over(
            &ResourceSource::directory(pack),
            &ResourceSource::directory(defaults),
        )
        .unwrap();
        let place = |name: &str| {
            let rect = atlas.sprites[name];
            assert_eq!(texel_at(&atlas, rect, 15, 15), [1, 2, 3, 255], "{name}");
            [rect.u0, rect.v0]
        };
        assert_eq!(place("gui/plain"), place("gui/repeat"));
        assert_ne!(place("gui/plain"), place("gui/clamped"));
    }
    #[test]
    fn unfit_gui_sprites_fall_back_without_losing_other_large_sprites() {
        let temp = tempfile::tempdir().unwrap();
        let defaults = temp.path().join("defaults");
        let pack = temp.path().join("pack");
        let gui = pack.join("assets/minecraft/textures/gui");
        fs::create_dir_all(&gui).unwrap();
        write_png(&defaults, "gui/panel", 16, 16);
        write_strip(
            &gui.join("panel.png"),
            MAX_ATLAS_SIZE,
            1,
            &[[9, 8, 7, 255]],
            None,
        );
        write_strip(
            &gui.join("blurred.png"),
            MAX_ATLAS_SIZE - 2,
            1,
            &[[9, 8, 7, 255]],
            None,
        );
        fs::write(
            gui.join("blurred.png.mcmeta"),
            r#"{"texture":{"blur":true}}"#,
        )
        .unwrap();
        write_strip(&gui.join("wide.png"), 2048, 64, &[[1, 2, 3, 255]], None);
        let atlases = pack.join("assets/minecraft/atlases");
        fs::create_dir_all(&atlases).unwrap();
        fs::write(
            atlases.join("items.json"),
            r#"{"sources":[{"type":"single","resource":"gui/panel","sprite":"item/panel_alias"}]}"#,
        )
        .unwrap();

        let atlas = HudAtlas::build_over(
            &ResourceSource::directory(pack),
            &ResourceSource::directory(defaults),
        )
        .unwrap();
        let panel = atlas.sprites["gui/panel"];
        assert_eq!(panel.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, panel, 15, 15), [255; 4]);
        assert!(!atlas.sprites.contains_key("gui/blurred"));
        assert!(!atlas.sprites.contains_key("item/panel_alias"));
        let wide = atlas.sprites["gui/wide"];
        assert_eq!(wide.texels((atlas.width, atlas.height)), (2048, 64));
        assert_eq!(texel_at(&atlas, wide, 2047, 63), [1, 2, 3, 255]);
    }

    #[test]
    fn gui_sprite_fit_accounts_for_shelves_glyphs_and_blur() {
        let width = MAX_ATLAS_SIZE - 1;
        let height = MAX_ATLAS_SIZE - GLYPH_ROWS - 1;
        assert!(gui_sprite_fits_atlas(width, height, false));
        assert!(!gui_sprite_fits_atlas(width + 1, 1, false));
        assert!(!gui_sprite_fits_atlas(1, height + 1, false));
        assert!(gui_sprite_fits_atlas(width - 2, height - 2, true));
        assert!(!gui_sprite_fits_atlas(width - 1, 1, true));
        assert!(!gui_sprite_fits_atlas(1, height - 1, true));
    }

    /// OptiFine random entity variants outside `textures/` pack under the names
    /// `RandomTextures` gives them; one beside its texture packs once, under its own.
    #[test]
    fn random_entity_variants_pack_under_their_scan_names() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-random-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let random = root.join("assets/minecraft/optifine/random/entity/pig");
        fs::create_dir_all(&random).unwrap();
        write_strip(&random.join("pig2.png"), 64, 64, &[[0, 200, 0, 255]], None);
        let beside = root.join("assets/minecraft/textures/entity/cat");
        fs::create_dir_all(&beside).unwrap();
        fs::write(beside.join("cat.properties"), "textures.1=2").unwrap();
        write_strip(&beside.join("cat.png"), 64, 32, &[[1, 1, 1, 255]], None);
        write_strip(&beside.join("cat2.png"), 64, 32, &[[0, 0, 200, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites["minecraft:optifine/random/entity/pig/pig2"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 200, 0, 255]);
        let rect = atlas.sprites["entity/cat/cat2"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
        assert!(atlas.random_textures.get("entity/pig/pig").is_some());
        fs::remove_dir_all(&root).unwrap();
    }
    /// A custom entity model's texture beside its model, outside `textures/`, packs under the
    /// name `atlas_name` gives it, so the model draws with it.
    #[test]
    fn cem_texture_beside_its_model_packs_under_its_atlas_name() {
        let root = std::env::temp_dir().join(format!("horizon-atlas-cem-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cem = root.join("assets/minecraft/optifine/cem");
        fs::create_dir_all(&cem).unwrap();
        write_strip(&cem.join("zombie2.png"), 64, 32, &[[0, 200, 0, 255]], None);
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let rect = atlas.sprites["minecraft:optifine/cem/zombie2"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 200, 0, 255]);
        fs::remove_dir_all(&root).unwrap();
    }
    /// A CEM texture's emissive overlay and blink frames pack beside it under their names, and
    /// the atlas registers the overlay and the blink, as it does a random variant's. A texture
    /// in a CEM folder whose name ends in `_e` with no base beside it packs as a texture.
    #[test]
    fn cem_companions_pack_and_register() {
        let root = std::env::temp_dir().join(format!(
            "horizon-atlas-cem-companions-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let cem = root.join("assets/minecraft/optifine/cem");
        let emf = root.join("assets/minecraft/emf/cem");
        fs::create_dir_all(&cem).unwrap();
        fs::create_dir_all(&emf).unwrap();
        write_strip(&cem.join("zombie2.png"), 64, 32, &[[0, 200, 0, 255]], None);
        write_strip(
            &cem.join("zombie2_e.png"),
            64,
            32,
            &[[200, 0, 0, 255]],
            None,
        );
        write_strip(
            &cem.join("zombie2_blink.png"),
            64,
            32,
            &[[0, 0, 200, 255]],
            None,
        );
        write_strip(
            &cem.join("zombie2_blink2.png"),
            64,
            32,
            &[[0, 200, 200, 255]],
            None,
        );
        write_strip(
            &cem.join("zombie2_blink_e.png"),
            64,
            32,
            &[[9, 9, 9, 255]],
            None,
        );
        fs::write(
            cem.join("zombie2_blink.properties"),
            "blinkLength=4\nblinkFrequency=100",
        )
        .unwrap();
        write_strip(
            &emf.join("enderman.png"),
            64,
            32,
            &[[200, 0, 200, 255]],
            None,
        );
        write_strip(
            &emf.join("enderman_e.png"),
            64,
            32,
            &[[200, 200, 0, 255]],
            None,
        );
        write_strip(
            &cem.join("alone_e.png"),
            64,
            32,
            &[[0, 200, 200, 255]],
            None,
        );
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        for (name, texel) in [
            ("minecraft:optifine/cem/zombie2", [0, 200, 0, 255]),
            ("minecraft:optifine/cem/zombie2_e", [200, 0, 0, 255]),
            ("minecraft:optifine/cem/zombie2_blink", [0, 0, 200, 255]),
            ("minecraft:optifine/cem/zombie2_blink2", [0, 200, 200, 255]),
            ("minecraft:optifine/cem/zombie2_blink_e", [9, 9, 9, 255]),
            ("minecraft:emf/cem/enderman", [200, 0, 200, 255]),
            ("minecraft:emf/cem/enderman_e", [200, 200, 0, 255]),
            ("minecraft:optifine/cem/alone_e", [0, 200, 200, 255]),
        ] {
            let rect = atlas.sprites[name];
            assert_eq!(texel_at(&atlas, rect, 0, 0), texel, "{name}");
        }
        assert_eq!(
            atlas.emissive.overlay("minecraft:optifine/cem/zombie2"),
            Some("minecraft:optifine/cem/zombie2_e")
        );
        assert_eq!(
            atlas
                .emissive
                .overlay("minecraft:optifine/cem/zombie2_blink"),
            Some("minecraft:optifine/cem/zombie2_blink_e")
        );
        assert_eq!(
            atlas.emissive.overlay("minecraft:emf/cem/enderman"),
            Some("minecraft:emf/cem/enderman_e")
        );
        assert_eq!(atlas.emissive.overlay("minecraft:optifine/cem/alone"), None);
        let blink = atlas.blinks.get("minecraft:optifine/cem/zombie2").unwrap();
        assert_eq!((blink.length, blink.frequency), (4, 100));
        assert_eq!(
            blink.frame(1, 0),
            Some("minecraft:optifine/cem/zombie2_blink")
        );
        assert!(atlas.blinks.get("minecraft:optifine/cem/alone").is_none());
        fs::remove_dir_all(&root).unwrap();
    }
    /// A random variant's emissive overlay packs beside the variant, under its name.
    #[test]
    fn variant_overlays_pack_under_their_names() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-overlay-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let random = root.join("assets/minecraft/optifine/random/entity/zombie");
        fs::create_dir_all(&random).unwrap();
        write_strip(
            &random.join("zombie3.png"),
            64,
            64,
            &[[0, 200, 0, 255]],
            None,
        );
        write_strip(
            &random.join("zombie3_e.png"),
            64,
            64,
            &[[200, 0, 0, 255]],
            None,
        );
        // A variant's blink frame, with its own overlay.
        write_strip(
            &random.join("zombie3_blink.png"),
            64,
            64,
            &[[0, 0, 200, 255]],
            None,
        );
        write_strip(
            &random.join("zombie3_blink_e.png"),
            64,
            64,
            &[[9, 9, 9, 255]],
            None,
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites["minecraft:optifine/random/entity/zombie/zombie3_blink_e"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [9, 9, 9, 255]);
        let rect = atlas.sprites["minecraft:optifine/random/entity/zombie/zombie3_e"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [200, 0, 0, 255]);
        assert_eq!(
            atlas
                .emissive
                .overlay("minecraft:optifine/random/entity/zombie/zombie3"),
            Some("minecraft:optifine/random/entity/zombie/zombie3_e")
        );
        fs::remove_dir_all(&root).unwrap();
    }
    /// Variants past the budget, in name order, stay out of the atlas.
    #[test]
    fn random_variants_stop_at_their_budget() {
        let dir = std::env::temp_dir().join(format!("horizon-atlas-budget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = ResourceSource::directory(dir.clone());
        let files: Vec<String> = ["a2.png", "a3.png", "a4.png"]
            .iter()
            .map(|n| (*n).to_owned())
            .collect();
        for f in &files {
            write_strip(&dir.join(f), 16, 16, &[[1, 2, 3, 255]], None);
        }
        let refs: Vec<&String> = files.iter().collect();
        // 256 texels each: 600 holds two.
        let kept = within_budget(&source, None, &HashMap::new(), &refs, 600);
        assert_eq!(kept, files[..2].iter().cloned().collect());
        assert_eq!(
            within_budget(&source, None, &HashMap::new(), &refs, 768).len(),
            3
        );
        // a2's overlay sorts before a3 by name, but every variant comes first.
        let overlay = "a2_e.png".to_owned();
        write_strip(&dir.join(&overlay), 16, 16, &[[1, 2, 3, 255]], None);
        let overlays: HashSet<String> = [overlay.clone()].into();
        let all = [&files[0], &overlay, &files[1]];
        let kept = budgeted(
            &source,
            None,
            &HashMap::new(),
            all.into_iter(),
            &overlays,
            &HashSet::new(),
            600,
        );
        assert_eq!(kept, [files[0].clone(), files[1].clone()].into());
        fs::remove_dir_all(&dir).unwrap();
    }
    /// An image the atlas refuses for its size, or one that would pass the budget, is left out
    /// without using the budget up: the smaller ones after it still fit. A strip is charged its
    /// first frame, as it is packed.
    #[test]
    fn refused_and_oversized_textures_leave_the_budget_to_the_rest() {
        let dir =
            std::env::temp_dir().join(format!("horizon-atlas-budget-skip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = ResourceSource::directory(dir.clone());
        let px = [[1, 2, 3, 255]];
        // Wider than the atlas takes: 2048x16 = 32768 texels, which no budget below holds.
        write_strip(&dir.join("a_wide.png"), 2048, 16, &px, None);
        // Fits the atlas, but alone passes a 600-texel budget.
        write_strip(&dir.join("b_big.png"), 32, 32, &px, None);
        write_strip(&dir.join("c_small.png"), 16, 16, &px, None);
        write_strip(&dir.join("c_small_e.png"), 16, 16, &px, None);
        let files: Vec<String> = ["a_wide.png", "b_big.png", "c_small.png", "c_small_e.png"]
            .iter()
            .map(|n| (*n).to_owned())
            .collect();
        let refs: Vec<&String> = files.iter().collect();
        assert_eq!(
            within_budget(&source, None, &HashMap::new(), &refs, 600),
            [files[2].clone(), files[3].clone()].into()
        );
        // With room for it, the big one is kept; the wide one never is.
        assert_eq!(
            within_budget(&source, None, &HashMap::new(), &refs, 1 << 20),
            files[1..].iter().cloned().collect()
        );
        // A 16x64 strip of four frames is packed as one 16x16 frame: 256 texels, not 1024.
        let strip = "d_strip.png".to_owned();
        write_strip(
            &dir.join(&strip),
            16,
            64,
            &[
                [1, 0, 0, 255],
                [2, 0, 0, 255],
                [3, 0, 0, 255],
                [4, 0, 0, 255],
            ],
            Some(r#"{"animation":{"frametime":2}}"#),
        );
        assert_eq!(
            within_budget(&source, None, &HashMap::new(), &[&strip], 300),
            [strip.clone()].into()
        );
        fs::remove_dir_all(&dir).unwrap();
    }
    /// A texture whose shadowed default fits the atlas passes the size gate at the
    /// default's size, as `decode_one` admits it, but is charged at the size it is
    /// packed at; without the default it is refused and charges nothing.
    #[test]
    fn a_shadowed_default_size_admits_a_texture_larger_than_the_atlas_gate() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-atlas-budget-shadow-{}",
            std::process::id()
        ));
        let shadow_dir = std::env::temp_dir().join(format!(
            "horizon-atlas-shadow-default-{}",
            std::process::id()
        ));
        for d in [&dir, &shadow_dir] {
            let _ = fs::remove_dir_all(d);
            fs::create_dir_all(d).unwrap();
        }
        let source = ResourceSource::directory(dir.clone());
        let shadow = ResourceSource::directory(shadow_dir.clone());
        let px = [[1, 2, 3, 255]];
        // Taller than the atlas gate (512) at its packed size: 1024x1024.
        write_strip(&dir.join("big.png"), 1024, 1024, &px, None);
        write_strip(&dir.join("small.png"), 16, 16, &px, None);
        // The same-named default `decode_one` gates on: 64x64.
        let default = shadow_dir.join("assets/minecraft/textures/entity/big.png");
        fs::create_dir_all(default.parent().unwrap()).unwrap();
        write_strip(&default, 64, 64, &px, None);
        let named: HashMap<String, String> = [
            ("big.png".to_owned(), "entity/big".to_owned()),
            ("small.png".to_owned(), "entity/small".to_owned()),
        ]
        .into();
        let files: Vec<String> = ["big.png", "small.png"]
            .iter()
            .map(|n| (*n).to_owned())
            .collect();
        let refs: Vec<&String> = files.iter().collect();
        // Charged at its packed 1024x1024 (1,048,576 texels): a smaller budget leaves
        // it out without charging, so the small one still fits.
        assert_eq!(
            within_budget(&source, Some(&shadow), &named, &refs, 600),
            [files[1].clone()].into()
        );
        assert_eq!(
            within_budget(&source, Some(&shadow), &named, &refs, (1 << 20) + 600),
            files.iter().cloned().collect::<HashSet<String>>()
        );
        // With no shadowed default, the gate is the packed size and it is refused.
        assert_eq!(
            within_budget(&source, None, &named, &refs, (1 << 20) + 600),
            [files[1].clone()].into()
        );
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&shadow_dir).unwrap();
    }
    /// A budget that holds one image keeps the random variant that already drew and drops the
    /// custom entity model's texture, though its path sorts first.
    #[test]
    fn a_models_texture_leaves_the_budget_after_a_random_variant() {
        let dir =
            std::env::temp_dir().join(format!("horizon-atlas-cem-budget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = ResourceSource::directory(dir.clone());
        let cem = "assets/minecraft/optifine/cem/zombie2.png".to_owned();
        let variant = "assets/minecraft/optifine/random/entity/zombie/zombie2.png".to_owned();
        for path in [&cem, &variant] {
            let file = dir.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
        }
        // 256 texels each: 256 holds the variant alone.
        let models: HashSet<String> = [cem.clone()].into();
        let kept = budgeted(
            &source,
            None,
            &HashMap::new(),
            [&cem, &variant].into_iter(),
            &HashSet::new(),
            &models,
            256,
        );
        assert_eq!(kept, [variant].into());
        fs::remove_dir_all(&dir).unwrap();
    }
    /// A CEM texture's companions budget with the overlays, after every model texture: a
    /// budget that holds the model's texture and a standalone `_e` texture holds neither
    /// companion, and no companion pushes a model texture out.
    #[test]
    fn a_cem_glow_budgets_as_an_overlay_not_a_model_texture() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-atlas-cem-companion-budget-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = ResourceSource::directory(dir.clone());
        let base = "assets/minecraft/optifine/cem/zombie2.png";
        let glow = "assets/minecraft/optifine/cem/zombie2_e.png";
        let blink = "assets/minecraft/optifine/cem/zombie2_blink.png";
        let alone = "assets/minecraft/optifine/cem/alone_e.png";
        for path in [base, glow, blink, alone] {
            let file = dir.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
        }
        let cem_files: Vec<(String, String)> = [base, glow, blink, alone]
            .iter()
            .map(|path| (path.to_string(), String::new()))
            .collect();
        // The companions the scans paired, as the atlas finds them beside the base.
        let companions: HashSet<String> = [glow.to_owned(), blink.to_owned()].into();
        let models = cem_base_textures(&cem_files, &companions);
        assert_eq!(
            models,
            [base.to_owned(), alone.to_owned()].into(),
            "a standalone `_e` texture with no base stays a model texture"
        );
        // 256 texels each: 512 holds both model textures and no companion.
        let named = cem_files.into_iter().collect::<HashMap<_, _>>();
        let kept = budgeted(
            &source,
            None,
            &named,
            named.keys(),
            &companions,
            &models,
            512,
        );
        assert_eq!(kept, [base.to_owned(), alone.to_owned()].into());
        fs::remove_dir_all(&dir).unwrap();
    }
    /// A texture the budget dropped takes its companions out of the kept set and off the
    /// walked files, named and walked alike, and theirs with them.
    #[test]
    fn a_dropped_bases_companions_leave_with_it() {
        // A named CEM base the budget skipped, with its named companions somehow kept.
        let base = "assets/minecraft/optifine/cem/zombie2.png".to_owned();
        let glow = "assets/minecraft/optifine/cem/zombie2_e.png".to_owned();
        let blink = "assets/minecraft/optifine/cem/zombie2_blink.png".to_owned();
        let blink_glow = "assets/minecraft/optifine/cem/zombie2_blink_e.png".to_owned();
        let named: HashMap<String, String> = [base.clone(), glow.clone(), blink.clone()]
            .into_iter()
            .map(|p| (p.clone(), p))
            .collect();
        let companions: HashSet<String> = [glow.clone(), blink.clone()].into();
        let mut kept: HashSet<String> = [glow.clone(), blink.clone()].into();
        let orphans = orphaned_companions(&named, &companions, &kept, "_e");
        // The glow's own companions leave with it too, whichever of the base's
        // companions the walk reaches first.
        let glow_blink = "assets/minecraft/optifine/cem/zombie2_e_blink.png".to_owned();
        let glow_blink_glow = "assets/minecraft/optifine/cem/zombie2_e_blink_e.png".to_owned();
        for companion in [&glow, &blink, &blink_glow, &glow_blink, &glow_blink_glow] {
            assert!(orphans.contains(companion), "{companion}");
        }
        kept.retain(|p| !orphans.contains(p));
        assert!(kept.is_empty());
        // A named model texture whose name only looks like a dropped texture's companion
        // (`a_e_blink2.png` with no `a_e_blink.png`, so no blink paired it) keeps its place.
        let dropped_glow = "assets/minecraft/optifine/cem/a_e.png".to_owned();
        let lookalike = "assets/minecraft/optifine/cem/a_e_blink2.png".to_owned();
        let named: HashMap<String, String> = [dropped_glow.clone(), lookalike.clone()]
            .into_iter()
            .map(|p| (p.clone(), p))
            .collect();
        let companions: HashSet<String> = [dropped_glow.clone()].into();
        let kept: HashSet<String> = [lookalike.clone()].into();
        let orphans = orphaned_companions(&named, &companions, &kept, "_e");
        assert!(!orphans.contains(&lookalike));
        // A dropped variant beside its texture: its walked companions are orphans too.
        let walked_base = "assets/minecraft/textures/entity/pig/pig2.png".to_owned();
        let named: HashMap<String, String> = [(walked_base.clone(), String::new())].into();
        let kept: HashSet<String> = HashSet::new();
        let orphans = orphaned_companions(&named, &HashSet::new(), &kept, "_e");
        for companion in [
            "assets/minecraft/textures/entity/pig/pig2_e.png",
            "assets/minecraft/textures/entity/pig/pig2_blink.png",
            "assets/minecraft/textures/entity/pig/pig2_blink2.png",
            "assets/minecraft/textures/entity/pig/pig2_blink_e.png",
            "assets/minecraft/textures/entity/pig/pig2_blink2_e.png",
        ] {
            assert!(orphans.contains(companion), "{companion}");
        }
    }
    #[test]
    fn content_mod_effect_icons_pack_under_their_namespace() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-effect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let icons = root.join("assets/gems/textures/mob_effect");
        fs::create_dir_all(&icons).unwrap();
        write_strip(&icons.join("glow.png"), 18, 18, &[[0, 0, 200, 255]], None);
        fs::write(
            root.join(horizon_items::content_namespaces::MARKER),
            br#"["gems"]"#,
        )
        .unwrap();
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites[horizon_client_core::potions::sprite("gems:glow").as_str()];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
        // The HUD and the inventory draw it from the effect's id, as vanilla's.
        let effect = crate::effects::EffectInstance::new("gems:glow", 600, 0);
        let icon = crate::hud_overlays::EffectIcon::from(&effect);
        let draws = crate::hud_overlays::effects(320, false, &[icon]);
        let mut batch = HudBatch::scratch([320, 240]);
        crate::hud_layout::paint(&mut batch, &atlas, &draws);
        assert!(batch.vertices.iter().any(|v| v.uv == [rect.u0, rect.v0]));
        let panels = {
            let space = crate::inventory_effects::EffectsSpace {
                screen_width: 320,
                origin: [72, 37],
                image_width: 176,
            };
            let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
            crate::inventory_effects::panels(
                &space,
                &vanilla,
                std::slice::from_ref(&effect),
                20.0,
                &|_| None,
                &|_| 60,
            )
        };
        batch.vertices.clear();
        crate::inventory_effects::paint(&mut batch, &atlas, &panels, [0, 0]);
        assert!(batch.vertices.iter().any(|v| v.uv == [rect.u0, rect.v0]));
        // An effect without an icon draws the missing sprite.
        let missing = atlas.sprites[MISSING_SPRITE];
        assert_eq!(texel_at(&atlas, missing, 0, 0), [0, 0, 0, 255]);
        assert_eq!(texel_at(&atlas, missing, 8, 0), [248, 0, 248, 255]);
        let effect = crate::effects::EffectInstance::new("gems:none", 600, 0);
        let draws = crate::hud_overlays::effects(320, false, &[(&effect).into()]);
        batch.vertices.clear();
        crate::hud_layout::paint(&mut batch, &atlas, &draws);
        assert!(
            batch
                .vertices
                .iter()
                .any(|v| v.uv == [missing.u0, missing.v0])
        );
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn animated_block_sprites_register_and_pack_their_first_mcmeta_frame() {
        let root = animated_root();
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let (rect, animation) = atlas
            .sprite_animations
            .iter()
            .find(|(_, animation)| animation.frame_count() == 2)
            .expect("the animated block sprite");
        // The mcmeta's list starts on the strip's second (blue) frame.
        assert_eq!(animation.frame(0), 1);
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, *rect, 0, 0), [0, 0, 255, 255]);
        assert_eq!(texel_at(&atlas, *rect, 15, 15), [0, 0, 255, 255]);
    }
    #[test]
    fn packed_pixels_come_back_the_same() {
        // Compression needs pixel bytes, not a resource reload's map/skin slots,
        // font rasterization and full-size atlas. Cover both literal bytes and
        // backreferences: transparent runs, solid rows, repeated patterned rows
        // and varied RGBA rows, with a buffer just beyond the 64 KiB window.
        let mut atlas = HudAtlas::fonts(&ResourceSource::default()).unwrap();
        atlas.width = 128;
        atlas.height = 160;
        atlas.pixels = (0..atlas.width * atlas.height)
            .flat_map(|i| {
                let x = (i % atlas.width) as u8;
                match i / atlas.width {
                    0..32 => [0; 4],
                    32..64 => [40, 80, 120, 255],
                    64..96 => [x, x.wrapping_mul(3), 255 - x, 128],
                    _ => [i as u8, (i / 128) as u8, 255 - i as u8, i as u8],
                }
            })
            .collect();
        let built = atlas.pixels.clone();
        atlas.pack_pixels();
        assert!(atlas.pixels.is_empty());
        assert!(atlas.packed.as_ref().unwrap().wait().len() < built.len());
        assert!(atlas.pixels() == built.as_slice());
        // Packing again keeps the same image.
        atlas.pack_pixels();
        assert!(atlas.pixels() == built.as_slice());
    }
    #[test]
    fn a_strip_frames_size_comes_from_its_mcmeta() {
        let root = animated_root();
        let block = root.join("assets/minecraft/textures/block");
        // A row of two frames with the animation's own frame size.
        write_strip(
            &block.join("test_row.png"),
            32,
            16,
            &[[0, 255, 0, 255], [255, 255, 0, 255]],
            Some(r#"{"animation": {"width": 16, "height": 16}}"#),
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites["block/test_row"];
        // The first frame is the left 16x16, not the whole row.
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 255, 0, 255]);
    }
    #[test]
    fn a_pack_directory_outside_the_walked_folders_still_packs() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let atlases = root.join("assets/minecraft/atlases");
        let custom = root.join("assets/minecraft/textures/custom");
        fs::create_dir_all(&atlases).unwrap();
        fs::create_dir_all(&custom).unwrap();
        fs::write(
            atlases.join("blocks.json"),
            r#"{"sources":[{"type":"directory","source":"custom","prefix":"custom/"}]}"#,
        )
        .unwrap();
        write_strip(
            &custom.join("test.png"),
            16,
            16,
            &[[40, 180, 80, 255]],
            None,
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites["custom/test"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 0), [40, 180, 80, 255]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A still item texture is the whole image, as `SpriteResourceLoader` loads one without an
    /// animation section: a mod's 64x32 texture keeps the right half its model's UVs reach (a
    /// cut to the top-left square left an item's parts drawing transparent texels).
    #[test]
    fn a_still_wide_item_texture_packs_whole() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-wide-item-{}", std::process::id()));
        let atlases = root.join("assets/minecraft/atlases");
        let item = root.join("assets/gear/textures/item");
        fs::create_dir_all(&atlases).unwrap();
        fs::create_dir_all(&item).unwrap();
        fs::write(
            atlases.join("items.json"),
            r#"{"sources": [{"type": "directory", "source": "item", "prefix": "item/"}]}"#,
        )
        .unwrap();
        // Top rows green, bottom rows red, no mcmeta.
        write_strip(
            &item.join("wide.png"),
            64,
            32,
            &[[0, 255, 0, 255], [255, 0, 0, 255]],
            None,
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["gear:item/wide"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (64, 32));
        assert_eq!(texel_at(&atlas, rect, 63, 0), [0, 255, 0, 255]);
        assert_eq!(texel_at(&atlas, rect, 63, 31), [255, 0, 0, 255]);
    }

    #[test]
    fn another_namespaces_animated_item_texture_packs_its_first_frame_and_animates() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-ns-anim-{}", std::process::id()));
        let atlases = root.join("assets/minecraft/atlases");
        let item = root.join("assets/lobby/textures/item/npc");
        fs::create_dir_all(&atlases).unwrap();
        fs::create_dir_all(&item).unwrap();
        fs::write(
            atlases.join("items.json"),
            r#"{"sources": [{"type": "directory", "source": "item", "prefix": "item/"}]}"#,
        )
        .unwrap();
        // A server pack's NPC skin: two 16x16 frames, green then red.
        write_strip(
            &item.join("skin.png"),
            16,
            32,
            &[[0, 255, 0, 255], [255, 0, 0, 255]],
            Some(r#"{"animation": {"frametime": 3}}"#),
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let rect = atlas.sprites["lobby:item/npc/skin"];
        // One frame, not the whole strip, which a model's UVs would span.
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 255, 0, 255]);
        let (_, animation) = atlas
            .sprite_animations
            .iter()
            .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
            .expect("the namespaced sprite animates");
        assert_eq!(animation.frame_count(), 2);
    }
    #[test]
    fn an_animated_texture_outside_item_folders_packs_its_first_frame_and_animates() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-dir-anim-{}", std::process::id()));
        let atlases = root.join("assets/minecraft/atlases");
        let custom = root.join("assets/minecraft/textures/custom");
        fs::create_dir_all(&atlases).unwrap();
        fs::create_dir_all(&custom).unwrap();
        fs::write(
            atlases.join("items.json"),
            r#"{"sources": [{"type": "directory", "source": "custom", "prefix": "custom/"}]}"#,
        )
        .unwrap();
        // A server pack's item under its own folder: two 16x16 frames, blue then yellow, and
        // a still 16x32 texture beside it.
        write_strip(
            &custom.join("gem.png"),
            16,
            32,
            &[[0, 0, 255, 255], [255, 255, 0, 255]],
            Some(r#"{"animation": {"frametime": 20}}"#),
        );
        write_strip(&custom.join("banner.png"), 16, 32, &[[9, 9, 9, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["custom/gem"];
        // One frame, not the whole strip squeezed into a slot.
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 0, 255, 255]);
        let (_, animation) = atlas
            .sprite_animations
            .iter()
            .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
            .expect("the sprite animates");
        assert_eq!(animation.frame_count(), 2);
        // A still texture there stays whole, as vanilla stitches it.
        let banner = atlas.sprites["custom/banner"];
        assert_eq!(banner.texels((atlas.width, atlas.height)), (16, 32));
    }
    #[test]
    fn an_inline_atlas_sprite_resolves_in_its_named_atlas() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-inline-{}", std::process::id()));
        let gui = root.join("assets/minecraft/textures/gui/sprites/boss_bar");
        fs::create_dir_all(&gui).unwrap();
        write_strip(
            &gui.join("pink_background.png"),
            16,
            16,
            &[[1, 2, 3, 255]],
            None,
        );
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let _ = fs::remove_dir_all(&root);
        let packed = atlas.sprites["gui/sprites/boss_bar/pink_background"];
        let missing = atlas.sprites[MISSING_SPRITE];
        let found = atlas
            .inline_sprite("minecraft:gui", "minecraft:boss_bar/pink_background")
            .unwrap();
        assert_eq!((found.u0, found.v0), (packed.u0, packed.v0));
        let none = atlas
            .inline_sprite("minecraft:gui", "minecraft:boss_bar/nope")
            .unwrap();
        assert_eq!((none.u0, none.v0), (missing.u0, missing.v0));
    }
    #[test]
    fn a_root_single_sprite_strip_taller_than_the_atlas_packs_one_frame() {
        let root = animated_root();
        let atlases = root.join("assets/minecraft/atlases");
        fs::create_dir_all(&atlases).unwrap();
        fs::write(
            atlases.join("items.json"),
            r#"{"sources":[{"type":"single","resource":"nexo:abc123"},
                {"type":"single","resource":"nexo:still"}]}"#,
        )
        .unwrap();
        // Plugin-generated names need no item/ prefix. Keep the production
        // strip's height, but use narrow frames to keep this fixture cheap.
        let textures = root.join("assets/nexo/textures");
        fs::create_dir_all(&textures).unwrap();
        write_strip(
            &textures.join("abc123.png"),
            16,
            32768,
            &[[255, 0, 0, 255], [0, 0, 255, 255]],
            Some(r#"{"animation":{"frames":[1024,0],"frametime":3}}"#),
        );
        write_strip(&textures.join("still.png"), 16, 32, &[[7, 8, 9, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["nexo:abc123"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 0, 255, 255]);
        let (_, animation) = atlas
            .sprite_animations
            .iter()
            .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
            .expect("the root-level single sprite animates");
        assert_eq!(animation.frame(0), 1024);
        assert_eq!(animation.frame(3), 0);
        assert_eq!(animation.frame_count(), 2048);
        assert_eq!(
            atlas.sprites["nexo:still"].texels((atlas.width, atlas.height)),
            (16, 32)
        );
    }
    #[test]
    fn an_animated_gui_sprite_packs_its_first_frame_and_animates() {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-gui-anim-{}", std::process::id()));
        let sprites = root.join("assets/minecraft/textures/gui/sprites/icon");
        fs::create_dir_all(&sprites).unwrap();
        // A GUI sprite like icon/music_notes: 4 frames stacked vertically (16x64),
        // with animation metadata, and a still 16x32 texture beside it.
        write_strip(
            &sprites.join("music_notes.png"),
            16,
            64,
            &[
                [10, 20, 30, 255],
                [40, 50, 60, 255],
                [70, 80, 90, 255],
                [100, 110, 120, 255],
            ],
            Some(r#"{"animation": {"frametime": 2}}"#),
        );
        write_strip(
            &sprites.join("static_badge.png"),
            16,
            32,
            &[[9, 9, 9, 255]],
            None,
        );
        let atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
            root.clone(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["gui/sprites/icon/music_notes"];
        // One frame, not the whole 16x64 strip squeezed into a slot.
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 15), [10, 20, 30, 255]);
        let (_, animation) = atlas
            .sprite_animations
            .iter()
            .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
            .expect("the gui sprite animates");
        assert_eq!(animation.frame_count(), 4);
        // A still texture there stays whole.
        let static_badge = atlas.sprites["gui/sprites/icon/static_badge"];
        assert_eq!(static_badge.texels((atlas.width, atlas.height)), (16, 32));
    }
    #[test]
    fn arbitrary_namespace_entity_textures_are_packed_without_content_marker() {
        let root = std::env::temp_dir().join(format!(
            "horizon-atlas-entity-namespace-{}",
            std::process::id()
        ));
        let file =
            root.join("assets/example/textures/entity/villager/profession/nested/engineer.png");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_strip(&file, 16, 16, &[[12, 34, 56, 255]], None);
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let rect = atlas.sprites["example:entity/villager/profession/nested/engineer"];
        assert_eq!(texel_at(&atlas, rect, 0, 0), [12, 34, 56, 255]);
        fs::remove_dir_all(root).unwrap();
    }

    /// A resource root with one plain item texture and these CIT files (relative path, contents).
    fn cit_root(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("horizon-atlas-cit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let item = root.join("assets/minecraft/textures/item");
        fs::create_dir_all(&item).unwrap();
        write_strip(&item.join("stick.png"), 16, 16, &[[90, 60, 30, 255]], None);
        let cit = root.join("assets/minecraft/optifine/cit");
        fs::create_dir_all(&cit).unwrap();
        for (rel, text) in files {
            fs::write(cit.join(rel), text).unwrap();
        }
        root
    }
    #[test]
    fn a_cit_item_rules_texture_is_packed_under_its_id() {
        let root = cit_root("plain", &[("a.properties", "items=stick\ntexture=a")]);
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("a.png"), 2, 2, &[[10, 200, 30, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (2, 2));
        assert_eq!(texel_at(&atlas, rect, 1, 1), [10, 200, 30, 255]);
    }
    #[test]
    fn a_cit_models_relative_texture_is_packed() {
        let root = cit_root(
            "model",
            &[
                ("a.properties", "items=stick\nmodel=sword"),
                (
                    "sword.json",
                    r#"{"parent":"item/generated","textures":{"layer0":"./blade"}}"#,
                ),
            ],
        );
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("blade.png"), 2, 2, &[[40, 50, 60, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/blade"];
        assert_eq!(texel_at(&atlas, rect, 1, 1), [40, 50, 60, 255]);
    }
    #[test]
    fn a_still_cit_texture_is_packed_whole() {
        // Not cut to a square as an unmarked strip would be: armour layers are 2:1.
        let root = cit_root("still", &[("a.properties", "items=stick\ntexture=a")]);
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("a.png"), 4, 2, &[[7, 8, 9, 255]], None);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (4, 2));
    }
    #[test]
    fn an_animated_cit_texture_packs_one_frame_and_animates() {
        let root = cit_root("anim", &[("a.properties", "items=stick\ntexture=a")]);
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(
            &cit.join("a.png"),
            16,
            48,
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
            Some(r#"{"animation": {"frametime": 2}}"#),
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
        assert_eq!(texel_at(&atlas, rect, 0, 0), [255, 0, 0, 255]);
        let animations: Vec<_> = atlas
            .sprite_animations
            .iter()
            .filter(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
            .collect();
        assert_eq!(animations.len(), 1);
        assert_eq!(animations[0].1.frame_count(), 3);
    }
    #[test]
    fn an_armor_rules_texture_is_packed_too() {
        let root = cit_root(
            "armor",
            &[(
                "a.properties",
                "type=armor\nitems=iron_chestplate\ntexture.iron_layer_1=a",
            )],
        );
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("a.png"), 64, 32, &[[1, 2, 3, 255]], None);
        let rules = crate::cit::load_rules(&ResourceSource::directory(root.clone()));
        assert_eq!(rules.len(), 1);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        // Worn armour draws from the same atlas, under the name the layer looks up.
        let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
        assert_eq!(rect.texels((atlas.width, atlas.height)), (64, 32));
        let layer = crate::cit_armor::layer_sprite(&rules[0], "minecraft:iron", false, false);
        assert!(atlas.sprites.contains_key(&layer.unwrap()));
    }
    #[test]
    fn named_cit_textures_pack_once_and_bad_ones_are_skipped() {
        let root = cit_root(
            "mixed",
            &[
                // Vanilla's own texture: already packed, under its usual name.
                (
                    "v.properties",
                    "items=stick
texture=item/stick",
                ),
                (
                    "sub.properties",
                    "items=bow
texture.bow_pulling_0=b",
                ),
                (
                    "broken.properties",
                    "items=apple
texture=broken",
                ),
                (
                    "wide.properties",
                    "items=egg
texture=wide",
                ),
            ],
        );
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("b.png"), 2, 2, &[[5, 6, 7, 255]], None);
        fs::write(cit.join("broken.png"), b"not a png").unwrap();
        // A valid still image past both the 1024-wide and 512-high limits;
        // one pixel beyond each boundary is enough to exercise refusal.
        write_strip(&cit.join("wide.png"), 1025, 513, &[[1, 1, 1, 255]], None);
        // Vanilla's stick is already packed when the CIT pass runs.
        let stick = ("item/stick".to_owned(), 16, 16, vec![0; 16 * 16 * 4]);
        let added = cit_sprites(&ResourceSource::directory(root.clone()), &[stick]);
        let names: Vec<_> = added.iter().map(|(image, _, _)| image.0.as_str()).collect();
        assert_eq!(names, ["horizon_cit:minecraft/optifine/cit/b"]);
        // And the atlas still builds around the broken and the too-wide texture.
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(
            atlas
                .sprites
                .contains_key("horizon_cit:minecraft/optifine/cit/b")
        );
        assert!(atlas.sprites.contains_key("item/stick"));
    }
    #[test]
    fn one_oversized_texture_leaves_the_others_in() {
        // `a` sorts first and claims more than any atlas; `b` is small and must still pack.
        let root = cit_root(
            "oversized",
            &[
                ("a.properties", "items=stick\ntexture=a"),
                ("b.properties", "items=apple\ntexture=b"),
            ],
        );
        let cit = root.join("assets/minecraft/optifine/cit");
        // Only the header is read for `a`: a PNG signature and an IHDR of 20000x20000.
        let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        header.extend(20000u32.to_be_bytes());
        header.extend(20000u32.to_be_bytes());
        fs::write(cit.join("a.png"), header).unwrap();
        write_strip(&cit.join("b.png"), 2, 2, &[[4, 5, 6, 255]], None);
        let added = cit_sprites(&ResourceSource::directory(root.clone()), &[]);
        let _ = fs::remove_dir_all(&root);
        let names: Vec<_> = added.iter().map(|(i, _, _)| i.0.as_str()).collect();
        assert_eq!(names, ["horizon_cit:minecraft/optifine/cit/b"]);
    }
    #[test]
    fn a_wide_grid_animation_packs_its_frame() {
        // 1104 wide is past the limit for a still texture, not for a row of 16x16 frames.
        let root = cit_root("grid", &[("a.properties", "items=stick\ntexture=a")]);
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("a.png"), 1104, 16, &[[9, 9, 9, 255]], None);
        let mcmeta = r#"{"animation":{"width":16,"height":16}}"#;
        fs::write(cit.join("a.png.mcmeta"), mcmeta).unwrap();
        let added = cit_sprites(&ResourceSource::directory(root.clone()), &[]);
        let _ = fs::remove_dir_all(&root);
        let sizes: Vec<_> = added.iter().map(|(i, _, _)| (i.1, i.2)).collect();
        assert_eq!(sizes, [(16, 16)]);
    }
    #[test]
    fn too_many_custom_item_textures_leave_them_out() {
        // A 1024 atlas holds the stick and the glyph rows, not an image 1100 wide.
        let image = |name: &str, side: u32| {
            let pixels = vec![0; (side * side * 4) as usize];
            (name.to_owned(), side, side, pixels)
        };
        let mut images = vec![image("item/stick", 16), image("horizon_cit:big", 1100)];
        let mut animated = vec!["horizon_cit:big".to_owned()];
        let extras = HashSet::from(["horizon_cit:big".to_owned()]);
        assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
        HudAtlas::layout_shrinking_largest(
            &mut images,
            &mut animated,
            &mut HashMap::new(),
            &extras,
            |_| HashSet::new(),
            &HashSet::new(),
            1024,
        )
        .unwrap();
        let names: Vec<_> = images.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(names, ["item/stick"]);
        assert!(animated.is_empty());
        // Without extras to leave out, it fails as before.
        let mut alone = vec![image("item/big", 1100)];
        let none = HashSet::new();
        assert!(
            HudAtlas::layout_shrinking_largest(
                &mut alone,
                &mut animated,
                &mut HashMap::new(),
                &none,
                |_| HashSet::new(),
                &HashSet::new(),
                1024
            )
            .is_err()
        );
    }
    #[test]
    fn a_root_without_cit_rules_packs_the_same_sprites() {
        let root = cit_root("none", &[("a.properties", "items=stick\ntexture=a")]);
        let cit = root.join("assets/minecraft/optifine/cit");
        write_strip(&cit.join("a.png"), 2, 2, &[[10, 200, 30, 255]], None);
        let with: HashSet<String> = HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        )
        .unwrap()
        .sprites
        .into_keys()
        .collect();
        fs::remove_dir_all(root.join("assets/minecraft/optifine")).unwrap();
        let without: HashSet<String> = HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        )
        .unwrap()
        .sprites
        .into_keys()
        .collect();
        let _ = fs::remove_dir_all(&root);
        assert!(without.is_subset(&with));
        let added: Vec<_> = with.difference(&without).collect();
        assert_eq!(added, ["horizon_cit:minecraft/optifine/cit/a"]);
        assert!(without.contains("item/stick"));
    }
    /// `count` images of `w x h`; layout reads only their sizes.
    fn sized(count: usize, w: u32, h: u32) -> Vec<PackedImage> {
        (0..count)
            .map(|i| (format!("i{i}"), w, h, Vec::new()))
            .collect()
    }
    /// The controller art is packed twice the size it is drawn, so GUI scale 2 samples it
    /// texel for texel. At scale 1 it is halved again, and nearest sampling drops a pack
    /// art's thin strokes (a green A reads as an F), so the atlas keeps a copy already
    /// filtered to that size.
    #[test]
    fn controller_art_gets_a_copy_filtered_for_gui_scale_one() {
        let temp =
            std::env::temp_dir().join(format!("horizon-scale-one-art-{}", std::process::id()));
        let (defaults, pack) = (temp.join("defaults"), temp.join("pack"));
        fs::create_dir_all(&defaults).unwrap();
        let art = pack.join("assets/horizon/textures/gui/controller/xb_a.png");
        fs::create_dir_all(art.parent().unwrap()).unwrap();
        let encoder = rgba_encoder(fs::File::create(&art).unwrap(), 32, 32);
        // Four 16x16 quarters in their own colours: each filtered texel keeps its quarter's.
        let quarters = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let pixels: Vec<u8> = (0..32 * 32)
            .flat_map(|i| quarters[((i / 32) / 16) * 2 + (i % 32) / 16])
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        let atlas = HudAtlas::build_over(
            &horizon_assets::resource_source::ResourceSource::directory(pack.clone()),
            &horizon_assets::resource_source::ResourceSource::directory(defaults.clone()),
        )
        .unwrap();
        let _ = fs::remove_dir_all(&temp);
        let name = "horizon:gui/controller/xb_a";
        let size = (atlas.width, atlas.height);
        assert_eq!(atlas.sprites[name].texels(size), (32, 32));
        let small = atlas.at_scale_one[name];
        assert_eq!(small.texels(size), (16, 16));
        let (tw, th) = small.texels(size);
        let (x, y) = (
            (small.u0 * atlas.width as f32).round() as u32,
            (small.v0 * atlas.height as f32).round() as u32,
        );
        let texel = |tx: u32, ty: u32| {
            let i = (((y + ty) * atlas.width + x + tx) * 4) as usize;
            [
                atlas.pixels[i],
                atlas.pixels[i + 1],
                atlas.pixels[i + 2],
                atlas.pixels[i + 3],
            ]
        };
        assert_eq!(texel(0, 0), quarters[0]);
        assert_eq!(texel(tw - 1, 0), quarters[1]);
        assert_eq!(texel(0, th - 1), quarters[2]);
        assert_eq!(texel(tw - 1, th - 1), quarters[3]);
    }
    fn assert_inside(images: &[PackedImage], width: u32, placements: &[(u32, u32)], free: u32) {
        assert_eq!(placements.len(), images.len(), "one placement per image");
        for ((_, w, h, _), (x, y)) in images.iter().zip(placements) {
            assert!(
                x + w <= width && y + h < free,
                "{x},{y} {w}x{h} outside {width}x{free}"
            );
        }
    }
    fn write_png(root: &Path, name: &str, w: u32, h: u32) {
        white_texture(
            &root.join(format!("assets/minecraft/textures/{name}.png")),
            w,
            h,
        );
    }

    fn white_texture(path: &Path, w: u32, h: u32) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let encoder = rgba_encoder(fs::File::create(path).unwrap(), w, h);
        let pixels = vec![255; (w * h * 4) as usize];
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    #[test]
    fn a_pack_texture_keeps_the_default_textures_gui_size() {
        let temp = std::env::temp_dir().join(format!("horizon-gui-size-{}", std::process::id()));
        let (defaults, pack) = (temp.join("defaults"), temp.join("pack"));
        write_png(&defaults, "gui/container/inventory", 256, 256);
        write_png(&defaults, "gui/sprites/widget/button", 200, 20);
        write_png(&defaults, "block/stone", 16, 16);
        write_png(&defaults, "item/compass", 16, 512);
        // Faithful 64x's inventory (past the 512 rows a texture may have),
        // 32x's button and stone, an animated strip, and a texture of its own.
        write_png(&pack, "gui/container/inventory", 1024, 1024);
        write_png(&pack, "gui/sprites/widget/button", 400, 40);
        write_png(&pack, "block/stone", 32, 32);
        write_png(&pack, "item/compass", 32, 1024);
        write_png(&pack, "gui/sprites/pack_only", 30, 10);
        // The strip animates in each: a still texture is the whole image, its folder aside.
        for root in [&defaults, &pack] {
            let meta = root.join("assets/minecraft/textures/item/compass.png.mcmeta");
            fs::write(meta, r#"{"animation": {}}"#).unwrap();
        }
        let atlas = HudAtlas::build_over(
            &horizon_assets::resource_source::ResourceSource::directory(pack.to_path_buf()),
            &horizon_assets::resource_source::ResourceSource::directory(defaults.to_path_buf()),
        )
        .unwrap();
        let _ = fs::remove_dir_all(&temp);
        let size = (atlas.width, atlas.height);
        for (name, gui, texels) in [
            ("gui/container/inventory", (256, 256), (1024, 1024)),
            ("gui/sprites/widget/button", (200, 20), (400, 40)),
            ("block/stone", (16, 16), (32, 32)),
            ("item/compass", (16, 16), (32, 32)),
            ("gui/sprites/pack_only", (30, 10), (30, 10)),
        ] {
            let r = atlas.sprites[name];
            assert_eq!(((r.w, r.h), r.texels(size)), (gui, texels), "{name}");
        }
    }
    /// A texture the pack cannot decode keeps the default it shadows, rather
    /// than leaving the sprite out of the atlas (#15523). The overlay is the one
    /// production resolves: `packs::resources` lays a pack's file over the game's
    /// own resources, a reload adds the generated sprites on top, and the atlas
    /// is built over that overlay as its own defaults (`UiResources::load`,
    /// `stage_pack`). The pack's broken file keeps a whole header at another
    /// size: the default's own GUI size is kept, not the header's.
    #[test]
    fn an_undecodable_pack_texture_keeps_the_default_sprite() {
        let temp = std::env::temp_dir().join(format!("horizon-broken-skin-{}", std::process::id()));
        let (defaults, packs_dir) = (temp.join("defaults"), temp.join("packs"));
        let pack = packs_dir.join("broken-skin");
        write_png(&defaults, "entity/player/wide/steve", 64, 32);
        let steve = "assets/minecraft/textures/entity/player/wide/steve.png";
        let broken = pack.join(steve);
        fs::create_dir_all(broken.parent().unwrap()).unwrap();
        write_png(&pack, "entity/player/wide/steve", 128, 128);
        // A whole IHDR, no image: `png_size` reads it, the decoder refuses it.
        let bytes = fs::read(&broken).unwrap();
        fs::write(&broken, &bytes[..100]).unwrap();
        fs::write(
            pack.join("pack.mcmeta"),
            br#"{"pack":{"description":"d","pack_format":97}}"#,
        )
        .unwrap();
        let resolved = crate::packs::resources(
            ResourceSource::directory(defaults.clone()),
            &crate::packs::folder(&packs_dir, crate::packs::RESOURCE_FORMAT),
        )
        .unwrap();
        let overlay = horizon_assets::resource_source::ResourceRoot::new(
            temp.clone(),
            temp.clone(),
            resolved,
        )
        .with_runtime_textures(
            [(
                "assets/horizon/textures/generated.png".to_owned(),
                crate::resource_source::Resource::bytes(vec![0]),
            )]
            .into(),
            Vec::new(),
        )
        .source()
        .clone();
        let atlas = HudAtlas::build_over(&overlay, &overlay).unwrap();
        let _ = fs::remove_dir_all(&temp);
        let size = (atlas.width, atlas.height);
        let r = atlas.sprites["entity/player/wide/steve"];
        assert_eq!(r.texels(size), (64, 32), "the default skin is used");
        assert_eq!(
            (r.w, r.h),
            (64, 32),
            "and it keeps the default's GUI size, not the broken header's"
        );
    }

    /// A bitmap font's `file` may be any texture, not only one under
    /// `textures/font`; the atlas packs it so the font can read its glyphs
    /// from there instead of copying them into the run-time region.
    #[test]
    fn a_bitmap_font_sheet_outside_font_is_packed() {
        let root = std::env::temp_dir().join(format!("horizon-font-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        write_png(&root, "hud/sheet", 16, 8);
        let def = root.join("assets/minecraft/font/default.json");
        fs::create_dir_all(def.parent().unwrap()).unwrap();
        fs::write(
            &def,
            r#"{"providers":[{"type":"bitmap","file":"minecraft:hud/sheet.png","ascent":7,"chars":["ab"]}]}"#,
        )
        .unwrap();
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let _ = fs::remove_dir_all(&root);
        let rect = atlas
            .sprites
            .get("hud/sheet")
            .expect("the font sheet is packed");
        assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 8));
    }

    /// A content mod's GUI textures join the atlas under its namespace;
    /// its other textures and vanilla's names stay as they were.
    #[test]
    fn a_content_mods_gui_textures_are_sprites_under_its_namespace() {
        let root = std::env::temp_dir().join(format!("horizon-mod-gui-{}", std::process::id()));
        write_png(&root, "gui/container/furnace", 256, 256);
        white_texture(
            &root.join("assets/mymod/textures/gui/container/machine.png"),
            176,
            166,
        );
        white_texture(
            &root.join("assets/mymod/textures/block/machine.png"),
            16,
            16,
        );
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(atlas.sprites["mymod:gui/container/machine"].w, 176);
        assert!(atlas.sprites.contains_key("gui/container/furnace"));
        assert!(!atlas.sprites.contains_key("mymod:block/machine"));
    }

    #[test]
    fn a_packaged_wide_gui_texture_survives_an_atlas_rebuild() {
        use std::io::Write;

        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("example.hmod");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        let png = encoded_rgba(1230, 216, &[19, 71, 131, 255].repeat(1230 * 216));
        zip.start_file(
            "assets/example/textures/gui/title/panorama.png",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&png).unwrap();
        zip.finish().unwrap();

        for _ in 0..2 {
            let pack = crate::packs::Pack::mod_layer(
                "example".into(),
                crate::packs::Source::Zip(archive.clone()),
            );
            let source = crate::packs::resources(ResourceSource::default(), &[pack]).unwrap();
            let atlas = HudAtlas::build(&source).unwrap();
            let rect = atlas.sprites["example:gui/title/panorama"];
            assert_eq!((rect.w, rect.h), (1230, 216));
            assert_eq!(texel_at(&atlas, rect, 1229, 215), [19, 71, 131, 255]);
            let mut batch = HudBatch::scratch([320, 240]);
            batch.sprite_scaled(
                &atlas,
                "example:gui/title/panorama",
                0.0,
                0.0,
                320.0,
                240.0,
                u32::MAX,
            );
            assert_eq!(batch.vertices.len(), 6);
        }
        let without_mod = HudAtlas::build(&ResourceSource::default()).unwrap();
        assert!(
            !without_mod
                .sprites
                .contains_key("example:gui/title/panorama")
        );
    }
    #[test]
    fn the_default_textures_keep_a_4096_wide_atlas() {
        let images = sized(400, 64, 64);
        let (width, placements, free) =
            HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
        assert_eq!(width, 4096);
        assert_inside(&images, width, &placements, free);
    }
    #[test]
    fn a_high_resolution_pack_widens_the_atlas_to_fit_the_gpu() {
        // 34 rows of three 1024x512 GUI textures: 17442 rows at 4096 wide,
        // past the 16384 GPUs allow (Faithful 64x needed 32768).
        let images = sized(100, 1024, 512);
        let (width, placements, free) =
            HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
        assert_eq!(width, 8192);
        assert!(free + GLYPH_ROWS <= MAX_ATLAS_SIZE);
        assert_inside(&images, width, &placements, free);
    }
    /// Every image's own pixels at its place after all of them are copied in, as `pack` does:
    /// a repeat shares its place with an identical image, so nothing is overwritten with
    /// other texels.
    fn assert_each_image_reads_back(
        images: &[PackedImage],
        width: u32,
        placements: &[(u32, u32)],
        free: u32,
    ) {
        let height = free + GLYPH_ROWS;
        let mut canvas = vec![0u8; width as usize * height as usize * 4];
        for ((_, w, h, data), (px, py)) in images.iter().zip(placements) {
            if data.is_empty() {
                continue;
            }
            for row in 0..*h {
                let src = &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize];
                let dst = (((py + row) * width + px) * 4) as usize;
                canvas[dst..dst + (w * 4) as usize].copy_from_slice(src);
            }
        }
        for ((name, w, h, data), (px, py)) in images.iter().zip(placements) {
            for row in 0..*h {
                let dst = (((py + row) * width + px) * 4) as usize;
                assert_eq!(
                    &canvas[dst..dst + (w * 4) as usize],
                    &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize],
                    "{name} row {row}"
                );
            }
        }
    }
    /// Pixels `fill` in a square of `side`.
    fn flat(name: &str, side: u32, fill: u8) -> PackedImage {
        (
            name.to_owned(),
            side,
            side,
            vec![fill; (side * side * 4) as usize],
        )
    }
    #[test]
    fn identical_images_share_one_place_but_pinned_and_empty_ones_do_not() {
        let images = vec![
            flat("a", 16, 7),
            flat("copy_of_a", 16, 7),
            flat("other", 16, 8),
            flat("same_size_other_pixels", 16, 9),
            flat("animated_copy_of_a", 16, 7),
            flat("bigger_but_same_fill", 32, 7),
            ("slot0".into(), 16, 16, Vec::new()),
            ("slot1".into(), 16, 16, Vec::new()),
        ];
        let pinned: HashSet<String> = ["animated_copy_of_a".to_owned()].into();
        let (width, placements, free) = HudAtlas::layout(&images, &pinned, MAX_ATLAS_SIZE).unwrap();
        assert_each_image_reads_back(
            &images
                .iter()
                .filter(|i| !i.3.is_empty())
                .cloned()
                .collect::<Vec<_>>(),
            width,
            &placements
                .iter()
                .zip(&images)
                .filter(|(_, i)| !i.3.is_empty())
                .map(|(p, _)| *p)
                .collect::<Vec<_>>(),
            free,
        );
        assert_eq!(
            placements[0], placements[1],
            "a repeat takes its first copy's place"
        );
        assert_ne!(placements[0], placements[2]);
        assert_ne!(placements[2], placements[3]);
        for pinned_or_distinct in [4, 5, 6, 7] {
            assert!(
                (0..pinned_or_distinct).all(|i| placements[i] != placements[pinned_or_distinct]),
                "image {pinned_or_distinct} keeps a place of its own"
            );
        }
        // Without the repeat the atlas is no larger than with it, and the places that are
        // distinct still keep their room apart.
        let distinct: Vec<PackedImage> = [0, 2, 3, 4, 5, 6, 7]
            .iter()
            .map(|&i| images[i].clone())
            .collect();
        let distinct_places: Vec<(u32, u32)> = [0, 2, 3, 4, 5, 6, 7]
            .iter()
            .map(|&i| placements[i])
            .collect();
        assert_apart(&distinct, width, &distinct_places, free);
        let (_, alone, alone_free) = HudAtlas::layout(&distinct, &pinned, MAX_ATLAS_SIZE).unwrap();
        assert_eq!(alone, distinct_places);
        assert_eq!(alone_free, free);
    }
    /// No two placed images touch (each keeps a texel of room right of and below it) and every
    /// one is inside the atlas and above the glyph rows.
    fn assert_apart(images: &[PackedImage], width: u32, placements: &[(u32, u32)], free: u32) {
        assert_inside(images, width, placements, free);
        let rects: Vec<(u32, u32, u32, u32)> = images
            .iter()
            .zip(placements)
            .map(|((_, w, h, _), (x, y))| (*x, *y, x + w + 1, y + h + 1))
            .collect();
        // A sweep over the rows would do; a grid of buckets keeps the test quick for thousands.
        let mut buckets: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, (x0, y0, x1, y1)) in rects.iter().enumerate() {
            for bx in x0 / 256..=(x1 - 1) / 256 {
                for by in y0 / 256..=(y1 - 1) / 256 {
                    buckets.entry((bx, by)).or_default().push(i);
                }
            }
        }
        for members in buckets.values() {
            for (n, &a) in members.iter().enumerate() {
                for &b in &members[n + 1..] {
                    let (p, q) = (rects[a], rects[b]);
                    assert!(
                        p.2 <= q.0 || q.2 <= p.0 || p.3 <= q.1 || q.3 <= p.1,
                        "images {a} {p:?} and {b} {q:?} overlap"
                    );
                }
            }
        }
    }
    #[test]
    fn the_skyline_places_a_mixed_pack_without_overlap() {
        // A deterministic mix of sizes, tallest first as `pack` sorts them.
        let mut images: Vec<PackedImage> = (0..3000u32)
            .map(|i| {
                let (w, h) = [
                    (16, 16),
                    (32, 32),
                    (64, 16),
                    (16, 48),
                    (128, 128),
                    (17, 17),
                    (5, 90),
                ][(i * 7 % 13 % 7) as usize];
                (format!("i{i}"), w, h, Vec::new())
            })
            .collect();
        images.push(("strip".into(), 64, 2400, Vec::new()));
        images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        for width in [4096, 8192] {
            let (placements, free) = HudAtlas::skyline(&images, width);
            assert_apart(&images, width, &placements, free);
        }
    }
    #[test]
    fn the_skyline_fills_the_room_beside_a_tall_animation_strip() {
        // One 64x6400 strip (a hat's 100-frame clock) first, then 40000 item sprites: a shelf
        // as tall as the strip holds one row of them and the rest take shelves below it
        // (9000 rows); the skyline puts them beside the strip, inside its 6400 rows.
        let mut images = sized(1, 64, 6400);
        images.extend(sized(40000, 16, 16));
        let (_, shelved) = HudAtlas::shelves(&images, 4096, true);
        let (placements, free) = HudAtlas::skyline(&images, 4096);
        assert!(shelved > 9000, "the shelves' waste is the point: {shelved}");
        assert!(free <= 6401, "the skyline fits beside the strip: {free}");
        assert_apart(&images, 4096, &placements, free);
        // `layout` takes it: the atlas is as small as the skyline makes it.
        let (width, placements, free) =
            HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
        assert_eq!((width, free), (4096, 6401));
        assert_apart(&images, width, &placements, free);
    }
    #[test]
    fn the_skyline_leaves_the_last_texel_of_each_row_and_column_free() {
        // Two images exactly the width apart cannot sit in one row: one texel of room each.
        let images = sized(2, 2048, 8);
        let (placements, _) = HudAtlas::skyline(&images, 4096);
        assert_eq!(placements, vec![(0, 0), (0, 9)]);
        let (placements, _) = HudAtlas::skyline(&images, 4100);
        assert_eq!(placements, vec![(0, 0), (2049, 0)]);
    }
    #[test]
    fn mixed_sizes_fill_the_ends_of_the_shelves() {
        // 15 images 9000 wide leave 7383 of a 16384 shelf unused each; the
        // 4000-wide ones (same height) come after them, and on shelves of their
        // own (4 to a shelf) the atlas is 19 shelves tall: past 16384 rows.
        // Each in a gap, it is 15.
        let mut images = sized(15, 9000, 1000);
        images.extend(sized(15, 4000, 1000));
        let (width, placements, free) = HudAtlas::layout(&images, &HashSet::new(), 16384).unwrap();
        assert_eq!(width, 16384);
        assert!(free + GLYPH_ROWS <= 16384);
        assert_inside(&images, width, &placements, free);
    }
    #[test]
    fn model_resolution_fallback_protects_font_sources_and_gui_aliases() {
        let root = animated_root();
        write_png(&root, "item/font_sheet", 32, 32);
        write_png(&root, "gui/panel", 32, 32);
        write_png(&root, "hash", 32, 32);
        let font = root.join("assets/minecraft/font/default.json");
        fs::create_dir_all(font.parent().unwrap()).unwrap();
        fs::write(
            font,
            r#"{"providers":[{"type":"bitmap","file":"minecraft:item/font_sheet.png","ascent":7,"chars":["a"]}]}"#,
        ).unwrap();
        let atlases = root.join("assets/minecraft/atlases");
        fs::create_dir_all(&atlases).unwrap();
        fs::write(
            atlases.join("items.json"),
            r#"{"sources":[
                {"type":"single","resource":"item/font_sheet","sprite":"font_alias"},
                {"type":"single","resource":"gui/panel","sprite":"gui_alias"},
                {"type":"single","resource":"hash"}
            ]}"#,
        )
        .unwrap();
        let images = vec![
            ("item/font_sheet".to_owned(), 32, 32, Vec::new()),
            ("item/blurred".to_owned(), 32, 32, Vec::new()),
            ("block/stone".to_owned(), 32, 32, Vec::new()),
        ];
        let models = reducible_model_sprites(
            &ResourceSource::directory(root.clone()),
            &images,
            &HashSet::from(["item/blurred".to_owned()]),
        );
        let _ = fs::remove_dir_all(root);
        assert_eq!(
            models,
            HashSet::from(["hash".to_owned(), "block/stone".to_owned()])
        );
    }
    #[test]
    fn overflowing_model_textures_shrink_without_changing_gui_sizes_or_slots() {
        let mut images = vec![
            (
                "nexo:hash".into(),
                1024,
                1024,
                [10, 20, 30, 255].repeat(1024 * 1024),
            ),
            (
                "gui/panel".into(),
                32,
                32,
                [40, 50, 60, 255].repeat(32 * 32),
            ),
            ("horizon/map".into(), 128, 128, Vec::new()),
        ];
        let models = HashSet::from(["nexo:hash".to_owned(), "horizon/map".to_owned()]);
        let mut sizes = HashMap::new();
        assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
        let (width, placements, free) = HudAtlas::layout_shrinking_largest(
            &mut images,
            &mut Vec::new(),
            &mut sizes,
            &HashSet::new(),
            |_| models.clone(),
            &HashSet::new(),
            1024,
        )
        .unwrap();
        assert_inside(&images, width, &placements, free);
        assert!(free + GLYPH_ROWS <= 1024);
        let model = images.iter().find(|i| i.0 == "nexo:hash").unwrap();
        assert_eq!((model.1, model.2), (256, 256));
        assert_eq!(model.3, [10, 20, 30, 255].repeat(256 * 256));
        assert_eq!(sizes["nexo:hash"], (1024, 1024));
        let gui = images.iter().find(|i| i.0 == "gui/panel").unwrap();
        assert_eq!((gui.1, gui.2), (32, 32));
        assert_eq!(gui.3, [40, 50, 60, 255].repeat(32 * 32));
        let slot = images.iter().find(|i| i.0 == "horizon/map").unwrap();
        assert_eq!((slot.1, slot.2), (128, 128));
        assert!(slot.3.is_empty());
    }
    /// Past the models, a mod's other textures lose resolution, the largest
    /// first and keeping their logical size and shape; vanilla's, the kept
    /// ones (font sheets) and run-time slots don't.
    #[test]
    fn overflowing_mod_textures_are_capped_largest_first() {
        let mut images = vec![
            (
                "big:gui/book".into(),
                1024,
                512,
                [1, 2, 3, 255].repeat(1024 * 512),
            ),
            (
                "gui/panel".into(),
                512,
                256,
                [7, 8, 9, 255].repeat(512 * 256),
            ),
            (
                "big:font/glyphs".into(),
                256,
                256,
                [5, 5, 5, 255].repeat(256 * 256),
            ),
            (
                "big:entity/boss".into(),
                128,
                128,
                [4, 5, 6, 255].repeat(128 * 128),
            ),
            ("big:gui/slot".into(), 128, 128, Vec::new()),
        ];
        let keep = HashSet::from(["big:font/glyphs".to_owned()]);
        let mods = HashSet::from(["big".to_owned()]);
        let mut sizes = HashMap::new();
        assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
        let (width, placements, free) = HudAtlas::layout_capping_mod_textures(
            &mut images,
            &mut sizes,
            &keep,
            &mods,
            &HashSet::new(),
            1024,
        )
        .unwrap();
        assert_inside(&images, width, &placements, free);
        let find = |name: &str| images.iter().find(|i| i.0 == name).unwrap().clone();
        let book = find("big:gui/book");
        assert_eq!((book.1, book.2), (256, 128));
        assert_eq!(book.3, [1, 2, 3, 255].repeat(256 * 128));
        assert_eq!(sizes["big:gui/book"], (1024, 512));
        // Smaller than the cap that was enough: left as it was.
        let boss = find("big:entity/boss");
        assert_eq!((boss.1, boss.2), (128, 128));
        assert!(!sizes.contains_key("big:entity/boss"));
        for (name, w, h) in [
            ("gui/panel", 512, 256),
            ("big:font/glyphs", 256, 256),
            ("big:gui/slot", 128, 128),
        ] {
            let image = find(name);
            assert_eq!((image.1, image.2), (w, h), "{name}");
        }
    }
    /// The last cap tried is 16 texels, also when halving would pass below it;
    /// a namespace no mod owns is never capped.
    #[test]
    fn mod_textures_are_capped_down_to_16_texels() {
        let mut images = vec![
            (
                "gui/wide".into(),
                1000,
                490,
                [1, 1, 1, 255].repeat(1000 * 490),
            ),
            ("m:gui/dot".into(), 31, 31, [2, 2, 2, 255].repeat(31 * 31)),
        ];
        assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
        let mut sizes = HashMap::new();
        // `m` is no mod's (a resource pack's own namespace): its texture stays whole.
        let none = HashSet::new();
        assert!(
            HudAtlas::layout_capping_mod_textures(
                &mut images,
                &mut sizes,
                &none,
                &none,
                &HashSet::new(),
                1024
            )
            .is_err()
        );
        assert!(sizes.is_empty());
        let mods = HashSet::from(["m".to_owned()]);
        HudAtlas::layout_capping_mod_textures(
            &mut images,
            &mut sizes,
            &none,
            &mods,
            &HashSet::new(),
            1024,
        )
        .unwrap();
        let dot = images.iter().find(|i| i.0 == "m:gui/dot").unwrap();
        assert_eq!((dot.1, dot.2), (16, 16));
        assert_eq!(sizes["m:gui/dot"], (31, 31));
    }
    #[test]
    fn fitting_models_keep_their_pixels_and_existing_logical_sizes() {
        let mut images = vec![("item/gem".into(), 32, 32, [1, 2, 3, 255].repeat(32 * 32))];
        let original = images.clone();
        let mut sizes = HashMap::from([("item/gem".to_owned(), (16, 16))]);
        let models = HashSet::from(["item/gem".to_owned()]);
        HudAtlas::layout_shrinking_largest(
            &mut images,
            &mut Vec::new(),
            &mut sizes,
            &HashSet::new(),
            |_| models.clone(),
            &HashSet::new(),
            1024,
        )
        .unwrap();
        assert_eq!(images, original);
        assert_eq!(sizes["item/gem"], (16, 16));
        // Protected oversized images remain an error; no unbounded retry or
        // silent removal of GUI/font resources when shrinking cannot help.
        images.push(("font/sheet".into(), 1024, 1024, Vec::new()));
        assert!(
            HudAtlas::layout_shrinking_largest(
                &mut images,
                &mut Vec::new(),
                &mut sizes,
                &HashSet::new(),
                |_| models.clone(),
                &HashSet::new(),
                1024,
            )
            .is_err()
        );
        assert_eq!((images[0].1, images[0].2), (1024, 1024));
        assert_eq!(sizes["item/gem"], (16, 16));
    }
    #[test]
    fn textures_that_cannot_fit_are_an_error_not_a_gpu_panic() {
        let error =
            HudAtlas::layout(&sized(300, 1024, 1024), &HashSet::new(), MAX_ATLAS_SIZE).unwrap_err();
        assert!(error.to_string().contains("do not fit a 16384x16384 atlas"));
        // One image wider than the largest atlas.
        assert!(HudAtlas::layout(&sized(1, 2048, 16), &HashSet::new(), 2048).is_err());
    }

    #[test]
    fn a_wrapped_border_repeats_the_opposite_edges() {
        // 2x2 texels a b / c d, one byte each in red.
        let image = (
            "x".to_owned(),
            2,
            2,
            [1u8, 2, 3, 4]
                .iter()
                .flat_map(|&v| [v, 0, 0, 255])
                .collect(),
        );
        let (_, w, h, data) = wrap_border(&image);
        assert_eq!((w, h), (4, 4));
        let red: Vec<u8> = data.chunks(4).map(|t| t[0]).collect();
        #[rustfmt::skip]
        assert_eq!(red, [
            4, 3, 4, 3,
            2, 1, 2, 1,
            4, 3, 4, 3,
            2, 1, 2, 1,
        ]);
    }

    /// A synthetic default font: two 8x8 glyphs, 3 and 5 pixels wide.
    fn two_glyph_font(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("horizon-fonts-{name}-{}", std::process::id()));
        let font = root.join("assets/minecraft/font");
        let textures = root.join("assets/minecraft/textures/font");
        fs::create_dir_all(&font).unwrap();
        fs::create_dir_all(&textures).unwrap();
        fs::write(
            font.join("default.json"),
            r#"{"providers":[{"type":"bitmap","file":"minecraft:font/test.png","ascent":7,"chars":["ab"]}]}"#,
        )
        .unwrap();
        let mut pixels = vec![0u8; 16 * 8 * 4];
        for y in 0..8 {
            for x in (0..3).chain(8..13) {
                pixels[(y * 16 + x) * 4 + 3] = 255;
            }
        }
        let encoder = rgba_encoder(fs::File::create(textures.join("test.png")).unwrap(), 16, 8);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        root
    }
    /// A pack layer that adds a font provider over the game's own resources:
    /// its `font/default.json` names `minecraft:font/test.png`, which only the
    /// game's root holds (`HudAtlas::build_over`'s `defaults`).
    fn pack_font_over_defaults(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "horizon-font-fallback-{name}-{}",
            std::process::id()
        ));
        let pack = base.join("pack");
        let vanilla = base.join("vanilla");
        fs::create_dir_all(pack.join("assets/minecraft/font")).unwrap();
        fs::create_dir_all(vanilla.join("assets/minecraft/textures/font")).unwrap();
        fs::write(
            pack.join("assets/minecraft/font/default.json"),
            r#"{"providers":[{"type":"bitmap","file":"minecraft:font/test.png","ascent":7,"chars":["ab"]}]}"#,
        )
        .unwrap();
        let mut pixels = vec![0u8; 16 * 8 * 4];
        for y in 0..8 {
            for x in (0..3).chain(8..13) {
                pixels[(y * 16 + x) * 4 + 3] = 255;
            }
        }
        let encoder = rgba_encoder(
            fs::File::create(vanilla.join("assets/minecraft/textures/font/test.png")).unwrap(),
            16,
            8,
        );
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        (pack, vanilla)
    }
    #[test]
    fn a_pack_overlay_reads_font_sheets_from_the_game_below_it() {
        let (pack, vanilla) = pack_font_over_defaults("sheets");
        let atlas = HudAtlas::build_over(
            &ResourceSource::directory(pack.clone()),
            &ResourceSource::directory(vanilla.clone()),
        )
        .unwrap();
        let glyph = atlas.font.glyph('a');
        let _ = fs::remove_dir_all(pack.parent().unwrap());
        assert!(glyph.rect.is_some(), "text draws, not the missing glyph");
        assert!(glyph.advance > 0.0);
    }
    #[test]
    fn the_fonts_only_atlas_measures_text_like_the_full_one() {
        let root = two_glyph_font("atlas");
        let full = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let fonts = HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        assert!(fonts.pixels.is_empty());
        let width = full.font.width("abba");
        assert!(width > 0.0);
        assert_eq!(fonts.font.width("abba"), width);
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn outlined_world_text_keeps_font_metrics_and_overrides_outline_color() {
        let root = two_glyph_font("world-outline");
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let mut batch = HudBatch::scratch([1, 1]);
        let text = crate::text::Text::colored("ab", 0xff0000);
        let outline = rgba(1, 2, 3, 128);
        let (advance, front) =
            batch.text_styled_outline_world(&atlas, &text, 10.0, 20.0, u32::MAX, outline);
        assert_eq!((advance, front, batch.vertices.len()), (10.0, 96, 108));
        assert!(batch.vertices[..front].iter().all(|v| v.color == outline));
        assert!(
            batch.vertices[front..]
                .iter()
                .all(|v| v.color == rgba(255, 0, 0, 255))
        );
        // Eight independently offset silhouettes, retaining both glyphs and
        // the bitmap font's advance (a=4, b=6); front text has no shadow.
        for (i, [dx, dy]) in [
            [-1.0, -1.0],
            [-1.0, 0.0],
            [-1.0, 1.0],
            [0.0, -1.0],
            [0.0, 1.0],
            [1.0, -1.0],
            [1.0, 0.0],
            [1.0, 1.0],
        ]
        .into_iter()
        .enumerate()
        {
            let at = batch.vertices[i * 12].pos;
            let main = batch.vertices[front].pos;
            assert_eq!(at, [main[0] + dx, main[1] + dy]);
            assert_eq!(batch.vertices[i * 12 + 6].pos[0] - at[0], 4.0);
        }
    }
    #[test]
    fn obfuscated_glyphs_keep_the_width() {
        let root = two_glyph_font("obfuscated");
        let fonts = HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let (a, b) = (fonts.font.glyph('a').advance, fonts.font.glyph('b').advance);
        let _ = fs::remove_dir_all(&root);
        assert_ne!(a, b);
        for _ in 0..20 {
            assert_eq!(fonts.font.random_glyph(&Default::default(), a).advance, a);
            assert_eq!(fonts.font.random_glyph(&Default::default(), b).advance, b);
        }
        // No glyph that wide: FontSet's missing glyph.
        let missing = fonts.font.random_glyph(&Default::default(), 30.0);
        assert!(missing.rect.is_none() && missing.right == 5.0);
    }

    #[test]
    fn component_shadow_color_overrides_text_call_shadow() {
        let root = two_glyph_font("component-shadow");
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let mut batch = HudBatch::scratch([320, 240]);
        let text = crate::text::Text::styled(
            "a",
            crate::text::Style {
                shadow_color: Some(0x8040_2010),
                ..Default::default()
            },
        );
        batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false);
        assert_eq!(batch.vertices.len(), 12);
        assert_eq!(batch.vertices[0].color, rgba(0x40, 0x20, 0x10, 0x80));
        batch.vertices.clear();
        batch.text_styled_world(&atlas, &text, 10.0, 10.0, u32::MAX, false);
        assert_eq!(batch.vertices.len(), 12);
        assert_eq!(batch.vertices[0].depth, 0.0);
        assert_eq!(batch.vertices[6].depth, 0.03);
        batch.vertices.clear();
        let no_shadow = crate::text::Text::styled(
            "a",
            crate::text::Style {
                shadow_color: Some(0),
                ..Default::default()
            },
        );
        batch.text_styled(&atlas, &no_shadow, 10.0, 10.0, u32::MAX, true);
        assert_eq!(batch.vertices.len(), 6);
        batch.vertices.clear();
        let gradient = crate::component::to_text(
            &serde_json::json!({
                "text": "",
                "extra": [
                    {"text": "a", "color": "#ff0000"},
                    {"text": "b", "color": "#0000ff"}
                ]
            }),
            &mut |_| crate::text::Text::empty(),
        );
        batch.text_styled(&atlas, &gradient, 10.0, 10.0, u32::MAX, false);
        assert_eq!(batch.vertices[0].color, rgba(255, 0, 0, 255));
        assert_eq!(batch.vertices[6].color, rgba(0, 0, 255, 255));
    }

    #[test]
    fn player_object_draws_an_inline_head() {
        let root = two_glyph_font("inline-head");
        write_png(&root, "entity/player/slim/alex", 64, 64);
        write_png(&root, "entity/player/wide/steve", 64, 64);
        let mut atlas = HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        )
        .unwrap();
        let text = crate::component::to_text(
            &serde_json::json!({"object":"player","player":{"id":"00000000-0000-0000-0000-000000000000"}}),
            &mut |_| crate::text::Text::empty(),
        );
        let mut batch = HudBatch::scratch([320, 240]);
        assert_eq!(
            batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false),
            8.0
        );
        assert_eq!(batch.vertices.len(), 12); // face and hat, six vertices each
        assert_eq!(batch.inline_profiles.len(), 1);
        atlas.set_object_skin("name:elyapluggin".into(), "entity/player/wide/steve".into());
        let named = crate::component::to_text(
            &serde_json::json!({"object":"player","player":{"name":"elyapluggin"}}),
            &mut |_| crate::text::Text::empty(),
        );
        batch.vertices.clear();
        batch.text_styled(&atlas, &named, 10.0, 10.0, u32::MAX, false);
        let skin = atlas.sprites["entity/player/wide/steve"];
        assert_eq!(batch.vertices[0].uv[0], skin.u0 + (skin.u1 - skin.u0) / 8.0);
        batch.vertices.clear();
        batch.text_styled(&atlas, &named, 10.0, 10.0, u32::MAX, true);
        assert_eq!(batch.vertices.len(), 24); // shadow and front, each with face and hat
        assert_eq!(batch.vertices[0].pos, [11.0, 10.0]);
        assert_eq!(batch.vertices[0].color, rgba(63, 63, 63, 255));
        assert_eq!(batch.vertices[12].pos, [10.0, 9.0]);
        assert_eq!(batch.vertices[12].color, u32::MAX);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn atlas_object_draws_an_item_sprite_inline() {
        let root = two_glyph_font("inline-item");
        write_png(&root, "item/porkchop", 16, 16);
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let text = crate::component::to_text(
            &serde_json::json!({
                "text": "a",
                "extra": [{"object": "atlas", "sprite": "minecraft:item/porkchop"}]
            }),
            &mut |_| crate::text::Text::empty(),
        );
        let mut batch = HudBatch::scratch([320, 240]);
        let width = batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false);
        assert_eq!(width, atlas.font.glyph('a').advance + 8.0);
        assert_eq!(batch.vertices.len(), 12); // glyph and one sprite
        let sprite = atlas.sprites["item/porkchop"];
        assert_eq!(batch.vertices[6].uv, [sprite.u0, sprite.v0]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn name_tags_draw_bold_text_and_tall_glyphs_like_any_text() {
        // `ascii.png`'s 8x8 'a' (4 pixels wide) and `accented.png`'s 9x12
        // 'й' (height 12, ascent 10: the breve above the line), 7 wide.
        let root = std::env::temp_dir().join(format!("horizon-name-tag-{}", std::process::id()));
        let textures = root.join("assets/minecraft/textures/font");
        fs::create_dir_all(root.join("assets/minecraft/font")).unwrap();
        fs::create_dir_all(&textures).unwrap();
        fs::write(
            root.join("assets/minecraft/font/default.json"),
            r#"{"providers":[
                {"type":"bitmap","file":"minecraft:font/a.png","ascent":7,"chars":["a"]},
                {"type":"bitmap","file":"minecraft:font/tall.png","height":12,"ascent":10,"chars":["й"]}]}"#,
        )
        .unwrap();
        for (name, (w, h), used) in [("a", (8, 8), 4), ("tall", (9, 12), 7)] {
            let pixels: Vec<u8> = (0..w * h)
                .flat_map(|i| [255, 255, 255, if i % w < used { 255 } else { 0 }])
                .collect();
            let file = fs::File::create(textures.join(format!("{name}.png"))).unwrap();
            let encoder = rgba_encoder(file, w, h);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        let text = crate::text::Text::literal("aй").bold();
        let mut batch = HudBatch::scratch([1, 1]);
        let behind = batch.name_tag(&atlas, &text, 0.0, u32::MAX, 0x3F00_0000);
        // Each quad's box: x0, y0, x1, y1.
        let boxes: Vec<[f32; 4]> = batch
            .vertices
            .as_chunks::<6>()
            .0
            .iter()
            .map(|q| [q[0].pos[0], q[0].pos[1], q[2].pos[0], q[2].pos[1]])
            .collect();
        // Advances 5 and 8, plus 1 each for bold: Font.width 15, centred.
        let x = -7.5;
        // Each glyph twice (bold), the copy a pixel right; 'й' in its 9x12
        // box from 3 pixels above the line, each bold quad 0.1 larger.
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        let expected = [
            [x - 0.1, -0.1, x + 8.1, 8.1],
            [x + 0.9, -0.1, x + 9.1, 8.1],
            [x + 5.9, -3.1, x + 15.1, 9.1],
            [x + 6.9, -3.1, x + 16.1, 9.1],
        ];
        for (got, want) in boxes[1..].iter().zip(expected) {
            assert!(near(*got, want), "{got:?} != {want:?}");
        }
        assert_eq!(boxes.len(), 1 + expected.len());
        // The background first: a pixel round the advances, 10 pixels tall.
        assert_eq!(behind, 6);
        assert_eq!(boxes[0], [x - 1.0, -1.0, x + 15.0, 9.0]);
    }

    #[test]
    fn effect_icons_are_painted_from_the_mob_effect_directory() {
        use crate::{effects::EffectInstance, hud_layout, hud_overlays, inventory_effects};
        // A synthetic resource tree exercises loading and painting together.
        // No Minecraft installation or GPU is needed for this regression test.
        let root =
            std::env::temp_dir().join(format!("horizon-effect-icons-{}", std::process::id()));
        for (name, size) in [
            ("mob_effect/levitation", 18),
            ("gui/sprites/hud/effect_background", 24),
            ("gui/sprites/container/inventory/effect_background", 32),
        ] {
            write_png(&root, name, size, size);
        }
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        ))
        .unwrap();
        let effect = EffectInstance::new("levitation", -1, 0);
        let icon = hud_overlays::EffectIcon::from(&effect);
        let draws = hud_overlays::effects(320, false, &[icon]);
        let mut batch = HudBatch::scratch([320, 240]);
        hud_layout::paint(&mut batch, &atlas, &draws);
        // Both the background and the 18x18 effect icon must reach the batch.
        assert_eq!(batch.vertices.len(), 12);
        let rect = atlas.sprites["mob_effect/levitation"];
        assert_eq!(batch.vertices[6].pos, [298.0, 30.0]);
        assert_eq!(batch.vertices[6].uv, [rect.u0, rect.v0]);
        assert_eq!(batch.vertices[8].uv, [rect.u1, rect.v1]);

        let panels = {
            let space = crate::inventory_effects::EffectsSpace {
                screen_width: 320,
                origin: [72, 37],
                image_width: 176,
            };
            let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
            crate::inventory_effects::panels(
                &space,
                &vanilla,
                std::slice::from_ref(&effect),
                20.0,
                &|_| None,
                &|_| 60,
            )
        };
        batch.vertices.clear();
        let tooltip = inventory_effects::paint(&mut batch, &atlas, &panels, [257, 44]);
        let lines = inventory_effects::tooltip(tooltip.unwrap());
        let plain: Vec<_> = lines.iter().map(|(t, c)| (t.plain(), *c)).collect();
        assert_eq!(
            plain,
            [
                ("levitation".to_owned(), u32::MAX),
                ("∞".to_owned(), u32::MAX)
            ]
        );
        assert_eq!(batch.vertices.len(), 24);
        assert_eq!(batch.vertices[18].pos, [257.0, 44.0]);
        assert_eq!(batch.vertices[18].uv, [rect.u0, rect.v0]);
        assert_eq!(batch.vertices[20].uv, [rect.u1, rect.v1]);

        // Wide panels retain the four-pixel border instead of stretching it.
        let panels = {
            let space = crate::inventory_effects::EffectsSpace {
                screen_width: 480,
                origin: [72, 37],
                image_width: 176,
            };
            let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
            crate::inventory_effects::panels(
                &space,
                &vanilla,
                std::slice::from_ref(&effect),
                20.0,
                &|_| None,
                &|_| 60,
            )
        };
        batch.vertices.clear();
        assert!(inventory_effects::paint(&mut batch, &atlas, &panels, [0, 0]).is_none());
        assert!(batch.vertices.iter().any(|v| v.color == 0xff808080));
        assert_eq!(batch.vertices[0].pos, [250.0, 37.0]);
        assert_eq!(batch.vertices[1].pos, [254.0, 37.0]);
        let background = atlas.sprites["gui/sprites/container/inventory/effect_background"];
        assert!(
            (batch.vertices[1].uv[0] - background.u0 - (background.u1 - background.u0) / 8.0).abs()
                < 1e-6
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gui_models_keep_separate_depth_runs_between_overlay_draws() {
        let mut batch = HudBatch::scratch([640, 480]);
        batch.scale = 2.0;
        let p = [
            [0.0, 0.0, 2.0],
            [0.0, 1.0, 2.0],
            [1.0, 1.0, 2.0],
            [1.0, 0.0, 2.0],
        ];
        let uv = [[0.0; 2]; 4];
        batch.quad([[0.0; 2]; 4], uv, u32::MAX);
        for _ in 0..2 {
            let start = batch.vertices.len();
            batch.quad_3d(p, uv, u32::MAX);
            batch.depth_since(start, [1.0, 2.0, 4.0, 6.0]);
        }
        batch.quad([[0.0; 2]; 4], uv, u32::MAX);
        assert_eq!(
            batch.runs(),
            vec![
                (0..6, Blend::Alpha),
                (6..12, Blend::Depth([2, 4, 6, 8])),
                (12..18, Blend::Depth([2, 4, 6, 8])),
                (18..24, Blend::Alpha),
            ]
        );
        assert!(
            batch
                .vertices
                .iter()
                .all(|v| v.depth.is_finite() && (0.0..=1.0).contains(&v.depth))
        );
    }

    #[test]
    fn gui_scene_overlays_share_depth_without_reordering_runs() {
        use OverlayDepth::{Tested, ThroughWalls};

        let mut batch = HudBatch::scratch([640, 480]);
        batch.scale = 2.0;
        let uv = [[0.0; 2]; 4];
        let face = |z| [[1.0, 2.0, z], [2.0, 2.0, z], [2.0, 3.0, z], [1.0, 3.0, z]];
        let clip = [1.0, 2.0, 4.0, 6.0];
        let scissor = [2, 4, 6, 8];
        batch.quad([[0.0; 2]; 4], uv, u32::MAX);
        for z in [3.0, 3.0, -1.0, 7.0, 5.0] {
            batch.quad_3d(face(z), uv, u32::MAX);
        }
        batch.depth_overlays_since(
            6,
            12,
            clip,
            [(18, Tested), (24, Tested), (30, ThroughWalls), (36, Tested)],
        );
        // An adjacent overlay-only scene starts clean even with the same
        // scissor and the tested mode on both sides of the boundary.
        batch.quad_3d(face(-f32::MAX), uv, u32::MAX);
        batch.quad_3d(face(f32::MAX), uv, u32::MAX);
        batch.depth_overlays_since(36, 36, clip, [(42, Tested), (48, ThroughWalls)]);
        batch.quad([[0.0; 2]; 4], uv, u32::MAX);

        let scene = |pass, overlay| Blend::DepthScene {
            clip: scissor,
            pass,
            overlay,
        };
        let runs = batch.runs();
        assert_eq!(
            runs,
            [
                (0..6, Blend::Alpha),
                (6..12, scene(0, None)),
                (12..24, scene(0, Some(Tested))),
                (24..30, scene(0, Some(ThroughWalls))),
                (30..36, scene(0, Some(Tested))),
                (36..42, scene(1, Some(Tested))),
                (42..48, scene(1, Some(ThroughWalls))),
                (48..54, Blend::Alpha),
            ]
        );
        assert_eq!(hud_pass_runs(&runs), (None, 1));
        assert_eq!(hud_pass_runs(&runs[1..]), (Some(scissor), 4));
        assert_eq!(hud_pass_runs(&runs[5..]), (Some(scissor), 2));
        assert_eq!(hud_pass_runs(&runs[7..]), (None, 1));
        // The overlays don't widen the base scene's range: those behind it clamp to the
        // far plane, those in front to the near one.
        assert_eq!(batch.vertices[6].depth, 0.0);
        assert_eq!(batch.vertices[12].depth, batch.vertices[6].depth);
        assert_eq!(batch.vertices[18].depth, 1.0);
        assert_eq!(batch.vertices[24].depth, 0.0);
        assert_eq!(batch.vertices[30].depth, 0.0);
        assert_eq!(batch.vertices[36].depth, 0.5);
        assert_eq!(batch.vertices[42].depth, 0.0);
    }

    #[test]
    fn gui_scene_overlays_keep_separate_passes_when_their_base_is_clipped() {
        let mut batch = HudBatch::scratch([320, 240]);
        let face = |x| {
            [
                [x, 0.0, 0.0],
                [x + 1.0, 0.0, 0.0],
                [x + 1.0, 1.0, 0.0],
                [x, 1.0, 0.0],
            ]
        };
        let clip = [0.0, 0.0, 10.0, 10.0];
        for _ in 0..2 {
            let start = batch.vertices.len();
            batch.quad_3d(face(5.0), [[0.0; 2]; 4], u32::MAX);
            batch.quad_3d(face(1.0), [[0.0; 2]; 4], u32::MAX);
            batch.depth_overlays_since(
                start,
                start + 6,
                clip,
                [(start + 12, OverlayDepth::Tested)],
            );
        }
        batch.clip_since(0, 0.0, 0.0, 4.0, 4.0);

        let runs = batch.runs();
        assert_eq!(runs.len(), 2);
        assert_eq!(batch.vertices.len(), 12);
        let scissor = Some([0, 0, 10, 10]);
        assert_eq!(hud_pass_runs(&runs), (scissor, 1));
        assert_eq!(hud_pass_runs(&runs[1..]), (scissor, 1));
    }

    #[test]
    fn a_gui_models_glint_follows_it_in_its_depth_pass() {
        let mut batch = HudBatch::scratch([640, 480]);
        batch.scale = 2.0;
        let face = |z: f32| [[0.0, 0.0, z], [0.0, 1.0, z], [1.0, 1.0, z], [1.0, 0.0, z]];
        let uv = [[0.25, 0.5]; 4];
        let start = batch.vertices.len();
        batch.quad_3d(face(1.0), uv, u32::MAX);
        batch.quad_3d(face(3.0), uv, u32::MAX);
        let glint = batch.vertices.len();
        batch.quad_3d_glint(face(3.0), uv, [[7.0, 8.0]; 4], true);
        batch.quad_3d_glint(face(1.0), uv, [[1.0, 2.0]; 4], false);
        batch.depth_glint_since(start, glint, [1.0, 2.0, 4.0, 6.0]);
        assert_eq!(
            batch.runs(),
            vec![
                (0..12, Blend::Depth([2, 4, 6, 8])),
                (12..24, Blend::DepthGlint([2, 4, 6, 8])),
            ]
        );
        // The glint shares its face's depth, normalised with the model's.
        assert_eq!(batch.vertices[12].depth, batch.vertices[6].depth);
        assert_eq!(batch.vertices[18].depth, batch.vertices[0].depth);
        // The shader picks the armour glint by u >= 4, the item's by u >= 2,
        // and masks by the atlas UV under the marker.
        assert_eq!(batch.vertices[12].uv, [4.25, 0.5]);
        assert_eq!(batch.vertices[12].glint_uv, [7.0, 8.0]);
        assert_eq!(batch.vertices[18].uv, [2.25, 0.5]);
        // A model with no glint keeps a single depth run.
        let start = batch.vertices.len();
        batch.quad_3d(face(1.0), uv, u32::MAX);
        batch.depth_glint_since(start, batch.vertices.len(), [1.0, 2.0, 4.0, 6.0]);
        assert_eq!(
            batch.runs().last(),
            Some(&(24..30, Blend::Depth([2, 4, 6, 8])))
        );
    }

    #[test]
    fn hud_shader_validates_both_fragment_entries() {
        let module = naga::front::wgsl::parse_str(include_str!("hud.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn inverted_ranges_split_the_draws_in_order() {
        let mut batch = HudBatch::scratch([854, 480]);
        let quad = |b: &mut HudBatch| b.quad([[0.0; 2]; 4], [[0.0; 2]; 4], 0);
        quad(&mut batch);
        let start = batch.vertices.len();
        quad(&mut batch);
        batch.invert_since(start);
        let start = batch.vertices.len();
        quad(&mut batch);
        batch.invert_since(start);
        batch.invert_since(batch.vertices.len());
        let start = batch.vertices.len();
        quad(&mut batch);
        batch.blend_since(start, Blend::Additive);
        quad(&mut batch);
        assert_eq!(
            batch.blends,
            vec![(6..18, Blend::Invert), (18..24, Blend::Additive)]
        );
        assert_eq!(
            batch.runs(),
            vec![
                (0..6, Blend::Alpha),
                (6..18, Blend::Invert),
                (18..24, Blend::Additive),
                (24..30, Blend::Alpha)
            ]
        );
    }

    #[test]
    fn blur_boundary_splits_blend_runs_without_losing_or_repeating_vertices() {
        let mut batch = HudBatch::scratch([854, 480]);
        for _ in 0..5 {
            batch.quad([[0.0; 2]; 4], [[0.0; 2]; 4], 0);
        }
        batch.blends = vec![
            (6..18, Blend::Invert),
            (18..24, Blend::Depth([0, 0, 10, 10])),
        ];
        for split in [0, 6, 12, 18, 24, 30] {
            let before = batch.runs_in(0..split);
            let after = batch.runs_in(split..30);
            let actual: Vec<_> = before
                .into_iter()
                .chain(after)
                .flat_map(|(range, blend)| range.map(move |v| (v, blend)))
                .collect();
            let expected: Vec<_> = batch
                .runs()
                .into_iter()
                .flat_map(|(range, blend)| range.map(move |v| (v, blend)))
                .collect();
            assert_eq!(actual, expected, "blur at {split}");
        }
    }
    #[test]
    fn removing_geometry_moves_the_rest_down_with_its_blends() {
        let vertex = |n: usize| HudVertex {
            pos: [n as f32, 0.0],
            uv: [0.0; 2],
            color: u32::MAX,
            depth: 0.0,
            glint_uv: [0.0; 2],
            cit_tint: u32::MAX,
            text: 0,
        };
        let mut batch = HudBatch::scratch([320, 240]);
        for n in 0..12 {
            batch.vertices.push(vertex(n));
            match n {
                3 => batch.blend_since(1, Blend::Invert),
                6 => batch.blend_since(5, Blend::Additive),
                10 => batch.blend_since(8, Blend::Invert),
                _ => {}
            }
        }
        // Cuts the end of the first run, the whole second and the start of the third.
        batch.blur_at = 10;
        batch.remove(3..9);
        assert_eq!(batch.blur_at, 4);
        let left: Vec<f32> = batch.vertices.iter().map(|v| v.pos[0]).collect();
        assert_eq!(left, [0.0, 1.0, 2.0, 9.0, 10.0, 11.0]);
        assert_eq!(batch.blends, [(1..3, Blend::Invert), (3..5, Blend::Invert)]);
    }
    #[test]
    fn container_origins_use_java_integer_division() {
        // Odd scaled dimensions, odd image sizes and an oversized panel.
        for (width, height) in [(640, 360), (641, 361), (456, 256), (534, 300), (100, 100)] {
            let batch = HudBatch {
                placement: None,
                pictures: Vec::new(),
                vertices: Vec::new(),
                scale: 3.0,
                width: width as f32,
                height: height as f32,
                patches: Vec::new(),
                blends: Vec::new(),
                next_scene_pass: 0,
                end_portal: EndPortalFill::default(),
                glint_alpha: 0.75,
                glint_colour: 0,
                game_time: 0.0,
                text_blocks: Vec::new(),
                item_pictures: Vec::new(),
                blur_at: 0,
                inline_profiles: Vec::new(),
                stock_hotbar_origin: None,
                dynamic_commands: Vec::new(),
                dynamic_store: None,
            };
            for (image_width, image_height) in [(195, 136), (176, 166), (176, 222)] {
                assert_eq!(
                    batch.centered_origin(image_width as f32, image_height as f32),
                    (
                        ((width - image_width) / 2) as f32,
                        ((height - image_height) / 2) as f32
                    )
                );
            }
        }
    }

    #[test]
    fn reset_matches_fresh_batch_and_retains_buffer_capacity() {
        let root = two_glyph_font("reset-reuse");
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let _ = fs::remove_dir_all(&root);

        let scale_a = GuiScale {
            requested: 2,
            unicode: false,
        };
        let scale_b = GuiScale {
            requested: 3,
            unicode: true,
        };
        // Downstream callers can still construct `HudBatch` by struct literal using only
        // its original public fields.
        let literal = HudBatch {
            placement: None,
            pictures: Vec::new(),
            vertices: Vec::new(),
            scale: 1.0,
            width: 320.0,
            height: 240.0,
            patches: Vec::new(),
            blends: Vec::new(),
            next_scene_pass: 0,
            end_portal: EndPortalFill::default(),
            glint_alpha: 0.75,
            glint_colour: 0,
            game_time: 0.0,
            text_blocks: Vec::new(),
            item_pictures: Vec::new(),
            blur_at: 0,
            inline_profiles: Vec::new(),
            stock_hotbar_origin: None,
            dynamic_commands: Vec::new(),
            dynamic_store: None,
        };
        assert_eq!(literal.width, 320.0);

        let mut reused = HudBatch::new([1280, 720], scale_a);
        let mut glyph_scratch = HudGlyphScratch::new();
        // Frame 1: populate every per-frame buffer and scalar field, including Blend::Depth,
        // Blend::DepthGlint, Blend::Invert, patches, inline_profiles, and glyph_scratch.
        reused.text_with_scratch(
            &atlas,
            "abbaabbaabba",
            4.0,
            6.0,
            u32::MAX,
            true,
            &mut glyph_scratch,
        );
        let depth_start = reused.vertices.len();
        let face = |z: f32| [[0.0, 0.0, z], [0.0, 4.0, z], [4.0, 4.0, z], [4.0, 0.0, z]];
        let uv = [[0.25, 0.5]; 4];
        reused.quad_3d(face(1.0), uv, u32::MAX);
        let glint_start = reused.vertices.len();
        reused.quad_3d_glint(face(2.0), uv, [[1.0, 2.0]; 4], false);
        reused.depth_glint_since(depth_start, glint_start, [0.0, 0.0, 8.0, 8.0]);
        let inv_start = reused.vertices.len();
        reused.fill(&atlas, 2.0, 3.0, 10.0, 5.0, rgba(10, 20, 30, 255));
        reused.invert_since(inv_start);
        reused.patches.push(crate::font::Patch {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            rgba: vec![255; 4],
        });
        reused
            .inline_profiles
            .push(Arc::new(serde_json::json!({"name": "Alex"})));
        reused.end_portal = EndPortalFill {
            sprites: [[0.1, 0.2, 0.3, 0.4], [0.5, 0.6, 0.7, 0.8]],
            game_time: 12.5,
        };
        reused.glint_alpha = 0.25;
        reused.glint_colour = rgba(12, 34, 56, 255);
        reused.game_time = 99.0;
        reused.blur_at = 18;

        let vert_cap = reused.vertices.capacity();
        let blend_cap = reused.blends.capacity();
        let patch_cap = reused.patches.capacity();
        let profile_cap = reused.inline_profiles.capacity();
        let glyph_cap = glyph_scratch.capacity();
        let glyph_ptr = glyph_scratch.0.as_ptr();
        assert!(vert_cap > 0 && blend_cap > 0 && patch_cap > 0 && profile_cap > 0 && glyph_cap > 0);
        assert!(glyph_scratch.is_empty());

        // Reset for frame 2 with a different window and GUI scale.
        reused.reset([1920, 1080], scale_b);
        let fresh = HudBatch::new([1920, 1080], scale_b);
        assert!(reused.vertices.is_empty());
        assert!(reused.blends.is_empty());
        assert!(reused.patches.is_empty());
        assert!(reused.pictures.is_empty());
        assert!(reused.inline_profiles.is_empty());
        assert_eq!(reused.scale, fresh.scale);
        assert_eq!(reused.width, fresh.width);
        assert_eq!(reused.height, fresh.height);
        assert_eq!(reused.end_portal, fresh.end_portal);
        assert_eq!(reused.glint_alpha, fresh.glint_alpha);
        assert_eq!(reused.glint_colour, fresh.glint_colour);
        assert_eq!(reused.game_time, fresh.game_time);
        assert_eq!(reused.blur_at, fresh.blur_at);
        assert!(reused.vertices.capacity() >= vert_cap);
        assert!(reused.blends.capacity() >= blend_cap);
        assert!(reused.patches.capacity() >= patch_cap);
        assert!(reused.inline_profiles.capacity() >= profile_cap);

        // Frame 2: draw identical geometry into both the reused (with external glyph scratch)
        // and fresh batches.
        let draw_frame = |b: &mut HudBatch, mut scratch: Option<&mut HudGlyphScratch>| {
            b.fill_gradient(
                &atlas,
                (1.0, 2.0, 20.0, 10.0),
                rgba(255, 0, 0, 255),
                rgba(0, 0, 255, 128),
            );
            if let Some(s) = &mut scratch {
                b.text_with_scratch(
                    &atlas,
                    "ab ba",
                    8.0,
                    12.0,
                    rgba(250, 240, 230, 255),
                    true,
                    s,
                );
            } else {
                b.text(&atlas, "ab ba", 8.0, 12.0, rgba(250, 240, 230, 255), true);
            }
            let start = b.vertices.len();
            b.quad_3d(face(1.5), uv, u32::MAX);
            b.depth_since(start, [1.0, 1.0, 10.0, 10.0]);
            b.blur_at = b.vertices.len() as u32;
            let colored = crate::text::Text::colored("ba", 0x00ff00);
            if let Some(s) = scratch {
                b.text_styled_with_scratch(&atlas, &colored, 3.0, 5.0, u32::MAX, false, s);
            } else {
                b.text_styled(&atlas, &colored, 3.0, 5.0, u32::MAX, false);
            }
        };
        let mut expected = HudBatch::new([1920, 1080], scale_b);
        draw_frame(&mut reused, Some(&mut glyph_scratch));
        draw_frame(&mut expected, None);

        assert!(glyph_scratch.is_empty());
        assert_eq!(glyph_scratch.capacity(), glyph_cap);
        assert_eq!(glyph_scratch.0.as_ptr(), glyph_ptr);
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&reused.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&expected.vertices),
        );
        assert_eq!(reused.blends, expected.blends);
        assert_eq!(reused.blur_at, expected.blur_at);
        assert_eq!(reused.runs(), expected.runs());
    }

    #[test]
    fn ascii_fast_path_matches_general_bidi_path_bit_for_bit() {
        let root = two_glyph_font("ascii-bidi-parity");
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let _ = fs::remove_dir_all(&root);

        let bold_italic = crate::text::Style {
            color: Some(0x33aa55),
            shadow_color: Some(0x8020_3040),
            bold: Some(true),
            italic: Some(true),
            underlined: Some(true),
            strikethrough: Some(true),
            ..Default::default()
        };
        let plain_style = crate::text::Style::color(0xffcc00);
        let multi_span = crate::text::Text::from_spans(vec![
            crate::text::Span::new("", plain_style.clone()),
            crate::text::Span::new("ab", plain_style.clone()),
            crate::text::Span::new("", bold_italic.clone()),
            crate::text::Span::new("ba", plain_style.clone()),
            crate::text::Span::new("ab (12)", bold_italic),
        ]);
        let cases = [
            crate::text::Text::empty(),
            crate::text::Text::literal("abba"),
            crate::text::Text::literal("ab (123) - [ba]"),
            crate::text::Text::styled(
                "aba",
                crate::text::Style {
                    bold: Some(true),
                    underlined: Some(true),
                    ..Default::default()
                },
            ),
            multi_span,
        ];

        for text in &cases {
            assert!(is_plain_ltr_ascii(text));
            for world in [false, true] {
                for shadow in [false, true] {
                    for outline in [None, Some((rgba(1, 2, 3, 200), [1.0, -1.0]))] {
                        let color = rgba(220, 210, 200, 240);
                        let mut fast_batch = HudBatch::scratch([320, 240]);
                        let mut fast_glyphs = Vec::new();
                        let fast_cursor = prepare_glyphs_ascii(
                            &atlas.font,
                            text,
                            10.0,
                            color,
                            world,
                            false,
                            &mut fast_glyphs,
                        );
                        fast_batch.emit_prepared_glyphs(
                            &atlas,
                            &fast_glyphs,
                            20.0,
                            shadow,
                            world,
                            outline,
                        );

                        let mut general_batch = HudBatch::scratch([320, 240]);
                        let mut general_glyphs = Vec::new();
                        let general_cursor = prepare_glyphs_general(
                            &atlas.font,
                            text,
                            10.0,
                            color,
                            world,
                            false,
                            &mut general_glyphs,
                            &mut general_batch.inline_profiles,
                        );
                        general_batch.emit_prepared_glyphs(
                            &atlas,
                            &general_glyphs,
                            20.0,
                            shadow,
                            world,
                            outline,
                        );

                        assert_eq!(fast_cursor.to_bits(), general_cursor.to_bits());
                        assert_eq!(
                            bytemuck::cast_slice::<HudVertex, u8>(&fast_batch.vertices),
                            bytemuck::cast_slice::<HudVertex, u8>(&general_batch.vertices),
                        );
                    }
                }
            }
        }

        // Plain `&str` `HudBatch::text_with_scratch` fast path matches
        // `text_styled_with_scratch(&Text::literal(...))` and `text(...)` while reusing
        // `HudGlyphScratch` capacity across calls.
        let mut fast_str = HudBatch::scratch([320, 240]);
        let mut styled_lit = HudBatch::scratch([320, 240]);
        let mut plain_str = HudBatch::scratch([320, 240]);
        let mut fast_scratch = HudGlyphScratch::new();
        let mut styled_scratch = HudGlyphScratch::new();
        for s in ["", "a", "abba", "ab (123) [ba]"] {
            for shadow in [false, true] {
                let adv_fast = fast_str.text_with_scratch(
                    &atlas,
                    s,
                    5.0,
                    7.0,
                    rgba(200, 180, 160, 255),
                    shadow,
                    &mut fast_scratch,
                );
                let adv_styled = styled_lit.text_styled_with_scratch(
                    &atlas,
                    &crate::text::Text::literal(s),
                    5.0,
                    7.0,
                    rgba(200, 180, 160, 255),
                    shadow,
                    &mut styled_scratch,
                );
                let adv_plain =
                    plain_str.text(&atlas, s, 5.0, 7.0, rgba(200, 180, 160, 255), shadow);
                assert_eq!(adv_fast.to_bits(), adv_styled.to_bits());
                assert_eq!(adv_fast.to_bits(), adv_plain.to_bits());
            }
        }
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&fast_str.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&styled_lit.vertices),
        );
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&fast_str.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&plain_str.vertices),
        );
        assert!(fast_scratch.is_empty());
        assert!(styled_scratch.is_empty());
        assert!(fast_scratch.capacity() >= "ab (123) [ba]".len());
        assert!(styled_scratch.capacity() >= "ab (123) [ba]".len());
    }

    #[test]
    fn world_text_marks_atlas_sprite_glyphs_for_the_pack_text_shader() {
        let root = two_glyph_font("atlas-sprite-glyph");
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let _ = fs::remove_dir_all(&root);
        let sprite = crate::text::Text::styled(
            "\u{fffc}",
            crate::text::Style {
                inline_object: Some(crate::text::InlineObject::Atlas {
                    atlas: "minecraft:gui".into(),
                    sprite: "example:panel".into(),
                    fallback: String::new(),
                }),
                ..Default::default()
            },
        );
        let mut world = HudBatch::scratch([320, 240]);
        world.text_styled_world(&atlas, &sprite, 0.0, 0.0, u32::MAX, false);
        assert!(!world.vertices.is_empty());
        for v in &world.vertices {
            // `core_text::draw_runs` reads the page back from the world vertex.
            assert_eq!(v.glint_uv, v.uv);
            let w = v.world_text_vertex([0.0; 3], 0, 0);
            let high = u16::from_le_bytes([w.normal[0] as u8, w.normal[1] as u8]);
            assert_eq!((w.light >> 16) | (u32::from(high) << 16), ATLAS_PAGE);
        }
        // GUI text keeps drawing the sprite as before.
        let mut gui = HudBatch::scratch([320, 240]);
        gui.text_styled(&atlas, &sprite, 0.0, 0.0, u32::MAX, false);
        assert!(!gui.vertices.is_empty());
        assert!(gui.vertices.iter().all(|v| v.text == 0));
    }

    #[test]
    fn non_ascii_legacy_and_rtl_text_bypass_ascii_fast_path() {
        let root = two_glyph_font("rtl-legacy-bypass");
        let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
        let _ = fs::remove_dir_all(&root);

        let legacy_span = crate::text::Text::literal("§cab");
        let rtl_text = crate::text::Text::literal("مرحبا ab");
        let accented = crate::text::Text::literal("café");
        let profile = Arc::new(serde_json::json!({"name": "Steve"}));
        let object_text = crate::text::Text::styled(
            "\u{fffc}",
            crate::text::Style {
                inline_object: Some(crate::text::InlineObject::Player {
                    profile: Arc::clone(&profile),
                    hat: false,
                    fallback: String::new(),
                }),
                ..Default::default()
            },
        );
        assert!(!is_plain_ltr_ascii(&legacy_span));
        assert!(!is_plain_ltr_ascii(&rtl_text));
        assert!(!is_plain_ltr_ascii(&accented));
        assert!(!is_plain_ltr_ascii(&object_text));

        // Legacy `§` through `HudBatch::text` still formats color and omits the `§c` code.
        let mut via_text = HudBatch::scratch([320, 240]);
        let mut via_legacy = HudBatch::scratch([320, 240]);
        let adv_a = via_text.text(&atlas, "§cab", 4.0, 8.0, u32::MAX, false);
        let adv_b = via_legacy.text_styled(
            &atlas,
            &crate::text::Text::legacy("§cab"),
            4.0,
            8.0,
            u32::MAX,
            false,
        );
        assert_eq!(adv_a.to_bits(), adv_b.to_bits());
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&via_text.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&via_legacy.vertices),
        );

        // RTL text takes the general bidi path and matches `text(&str)` identically.
        assert_ne!(crate::bidi::visual(&rtl_text).as_ref(), &rtl_text);
        let mut rtl_styled = HudBatch::scratch([320, 240]);
        let mut rtl_str = HudBatch::scratch([320, 240]);
        let adv_rtl = rtl_styled.text_styled(&atlas, &rtl_text, 4.0, 8.0, u32::MAX, true);
        let adv_str = rtl_str.text(&atlas, "مرحبا ab", 4.0, 8.0, u32::MAX, true);
        assert_eq!(adv_rtl.to_bits(), adv_str.to_bits());
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&rtl_styled.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&rtl_str.vertices),
        );

        // Inline player object still records its profile and clears `HudGlyphScratch` after draw
        // so no `InlineObject` `Arc`s are retained between calls while capacity stays warm.
        let mut obj_batch = HudBatch::scratch([320, 240]);
        let mut obj_scratch = HudGlyphScratch::new();
        obj_batch.text_styled_with_scratch(
            &atlas,
            &object_text,
            0.0,
            0.0,
            u32::MAX,
            false,
            &mut obj_scratch,
        );
        assert_eq!(obj_batch.inline_profiles.len(), 1);
        assert!(obj_scratch.is_empty());
        assert!(obj_scratch.capacity() >= 1);
        drop(object_text);
        obj_batch.inline_profiles.clear();
        assert_eq!(Arc::strong_count(&profile), 1);
        obj_scratch.clear();
        assert!(obj_scratch.is_empty());
        assert!(obj_scratch.capacity() >= 1);
    }
}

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
