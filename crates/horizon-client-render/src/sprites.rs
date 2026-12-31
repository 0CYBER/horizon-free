//! Shared nearest-sampled sprite array for block and item textures.
use crate::{
    Result,
    resource_source::{ResourceRoot, ResourceSource},
    sprite_cache::Decoded,
};
use horizon_assets::animation::{AnimationClip, AnimationMetadata};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

include!("sprites/animation.rs");
include!("sprites/imaging.rs");

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StillKey {
    frame: u64,
    pbr: u64,
    side: u32,
    settings: [u32; 2],
    flags: [bool; 4],
}

/// Colour sprite limits, separate from HUD/entity PNGs and the final GPU array budget.
/// Stock colour sheets top out at 128 KiB RGBA; 32 MiB also admits a 2048² sprite and
/// long strips of small frames. Only actual texels count here, not a strip's squared side.
const MAX_SPRITE_RGBA_BYTES: usize = 32 << 20;
// A 16-bit RGBA source can use twice the bytes of the decoded RGBA8 image.
const MAX_SPRITE_PNG_BYTES: u64 = 72 << 20;
/// Allow frame tables and animation sequences as well as RGBA, without letting a
/// single small-pixel strip allocate unbounded per-frame bookkeeping.
const MAX_SPRITE_STORAGE_BYTES: usize = 64 << 20;
/// Bound metadata parsing independently of the decoded pixels.
const MAX_SPRITE_METADATA_BYTES: u64 = 64 << 10;
const SPRITE_PNG_SCRATCH_BYTES: usize = 4 << 20;
const PREFETCH_WORKERS: usize = 8;

struct SpriteMemory {
    sheet: usize,
    ready: usize,
    native: usize,
}
impl Default for SpriteMemory {
    fn default() -> Self {
        Self {
            sheet: MAX_SPRITE_RGBA_BYTES,
            ready: 128 << 20,
            // Holds ordinary 256x packs as well as smaller packs with many animations.
            native: 512 << 20,
        }
    }
}

fn native_colour_bytes(
    frames: usize,
    animation: Option<&AnimationMetadata>,
    physical: usize,
) -> usize {
    // Each sequence entry is two u32s and a cumulative u64. For a filtered explicit
    // sequence, allow spare capacity and charge even the entries the clip discards.
    let entries = animation.map_or(0, |a| a.frames.as_ref().map_or(physical, Vec::len));
    frames.saturating_add(entries.saturating_mul(32))
}

#[derive(Default)]
pub struct Sprites {
    source: ResourceSource,
    /// Edge length of every array layer and the layers' current frames, set
    /// by [`Sprites::finish`].
    pub size: u32,
    /// Smallest native layer before array-size resampling.
    pub minimum_size: u32,
    pub pixels: Vec<u8>,
    /// Native-resolution first frames (square RGBA8, at the layer's native longer side) retained by
    /// [`Sprites::finish`] for layers whose native side exceeded [`Self::size`]. Empty when every
    /// texture fits in the chosen array edge.
    pub oversized_pixels: BTreeMap<u32, Vec<u8>>,
    pub layers: BTreeMap<String, u32>,
    pub animations: Vec<SpriteAnimation>,
    pub opaque: Vec<bool>,
    pub translucent: Vec<bool>,
    /// Each layer's `MipmapGenerator` settings.
    pub mips: Vec<crate::mipmap::Settings>,
    /// Each layer's frames at the texture's own resolution, its longer side first, and the
    /// frame shown first. Square unless `shapes` names the layer.
    native: Vec<(u32, Arc<Vec<Vec<u8>>>, usize)>,
    /// Per-layer 2D prefix sums of non-opaque texels across all frames, built lazily for
    /// [`Sprites::region_opaque`] and cleared by [`Sprites::finish`].
    alpha_prefix: Vec<std::sync::OnceLock<Box<[u32]>>>,
    /// The width and height of the frames of each layer whose frames are not square: they are
    /// squared once, at the layers' size, by [`Sprites::finish`].
    shapes: std::collections::HashMap<u32, [u32; 2]>,
    /// LabPBR maps (`_n` normals, `_s` specular) beside their texture, by layer: only layers
    /// that have either map appear (a layer absent here has neither), so the common case
    /// retains no per-layer slots. Their frames are at their own resolution (square).
    pbr: BTreeMap<u32, [Option<(u32, Arc<Vec<Vec<u8>>>)>; 2]>,
    /// The layers' normal and specular maps at `pbr_size`, layer after layer, set by
    /// [`Sprites::finish`]: empty when no texture has either.
    pub normals: Vec<u8>,
    pub specular: Vec<u8>,
    pub pbr_size: u32,
    /// Still textures by their pixels, their LabPBR maps and mip settings: mods copy vanilla's
    /// textures under their own names, and one layer serves them all (the GPU's array may
    /// hold as few as 2048).
    still: std::collections::HashMap<StillKey, u32>,
    /// Names a connected-texture rule matches by name (`matchTiles`, `connectTiles`): each keeps a
    /// layer of its own ([`Sprites::keep_apart`]).
    apart: std::collections::HashSet<String>,
    /// Decoded textures kept on disk between launches ([`Sprites::with_disk_cache`]).
    disk: Option<crate::sprite_cache::SpriteCache>,
    /// Textures [`Sprites::prefetch`] decoded ahead of their insert, by sprite name or
    /// resource path.
    ready: std::collections::HashMap<String, Decoded>,
    ready_bytes: usize,
    /// Retained colour frames and animation data, independent of the resampled array.
    native_bytes: usize,
    /// Per-layer charge currently attributed to `native_bytes` (parallel to `native`).
    native_charges: Vec<usize>,
    memory: SpriteMemory,
    /// Textures past [`max_layers`] that the missing texture stands in for
    /// ([`Sprites::plan_within_capacity`]).
    dropped: std::collections::HashSet<String>,
    /// The one missing texture layer those share.
    overflow_layer: Option<u32>,
    /// Names whose load failed, so their layer is the missing texture's: they are not loaded
    /// sprites, whatever [`Sprites::layers`] holds for them.
    failed: std::collections::HashSet<String>,
    /// Layers [`Sprites::insert_flat`] made itself, by name: a resource texture under the same
    /// name never stands in for the synthetic flat layer.
    flat_layers: std::collections::HashMap<String, u32>,
}
/// The most block sprite layers the renderer draws from: the arrays the opened adapter binds
/// (`gfx::adapter_sprite_arrays`, eight until one is open) of the layers known before the GPU
/// is (`gfx::sprite_split`, 2048 unless `HORIZON_SPRITE_SPLIT` asks for fewer). A GPU that
/// holds fewer layers per array still refuses more, as before.
pub fn max_layers() -> usize {
    crate::gfx::adapter_sprite_arrays() as usize * crate::gfx::sprite_split() as usize
}
/// Layers [`Sprites::plan_within_capacity`] keeps free for what later loaders add
/// (connected-texture tiles, run-time sprites).
const LATE_LAYERS: usize = 512;
/// Edge length of vanilla's block textures: the smallest array layer.
pub const SPRITE_SIZE: u32 = 16;
/// The largest sprite array (all layers of the top mip level) when the settings leave it to
/// Horizon: resource packs with bigger textures are sampled down to fit.
pub const DEFAULT_TEXTURE_BUDGET: u64 = 256 << 20;
/// The budget in bytes the next resource load keeps to (`set_texture_budget`).
static TEXTURE_BUDGET: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(DEFAULT_TEXTURE_BUDGET);
/// Scales the default texture budget on low-RAM machines when the user leaves
/// `textureBudgetMiB` at 0 (Auto).
pub fn default_texture_budget_for_ram(ram_bytes: Option<u64>) -> u64 {
    match ram_bytes {
        Some(b) if b <= (4u64 << 30) => 64 << 20,
        Some(b) if b <= (8u64 << 30) => 128 << 20,
        _ => DEFAULT_TEXTURE_BUDGET,
    }
}
/// The block textures' budget from the `textureBudgetMiB` setting (0 for the default), for
/// resources loaded from now on.
pub fn set_texture_budget(mib: u32) {
    let bytes = match mib {
        0 => default_texture_budget_for_ram(horizon_system::ram_bytes()),
        mib => u64::from(mib) << 20,
    };
    TEXTURE_BUDGET.store(bytes, std::sync::atomic::Ordering::Relaxed);
}
/// Whether each split-screen seat's resource loads read the resource packs' LabPBR maps
/// (`set_labpbr_maps`). The sprite loader is shared by all games, but each renderer has its own
/// shader-pack material state, so this must not be a single process-wide flag.
static LABPBR_MAPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Whether resource loads from now on read the resource packs' LabPBR maps beside their block
/// textures. Native material stages and terrain shader packs read them; without a pack they cost
/// neither loading time nor video memory.
pub fn set_labpbr_maps(on: bool) {
    let bit = 1u32.checked_shl(horizon_hooks::seat() as u32).unwrap_or(0);
    if on {
        LABPBR_MAPS.fetch_or(bit, std::sync::atomic::Ordering::Relaxed);
    } else {
        LABPBR_MAPS.fetch_and(!bit, std::sync::atomic::Ordering::Relaxed);
    }
}
/// Whether resource loads read the LabPBR maps (`set_labpbr_maps`).
pub fn labpbr_maps() -> bool {
    let bit = 1u32.checked_shl(horizon_hooks::seat() as u32).unwrap_or(0);
    LABPBR_MAPS.load(std::sync::atomic::Ordering::Relaxed) & bit != 0
}
/// The LabPBR maps' budget in bytes from the `pbrBudgetMiB` setting (0 follows the block
/// textures' budget), for resources loaded from now on.
static PBR_BUDGET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The LabPBR maps' budget from the `pbrBudgetMiB` setting, so a pack's colours and its maps
/// can be sized apart; 0 gives the maps their share of the block textures' budget again.
pub fn set_pbr_budget(mib: u32) {
    PBR_BUDGET.store(u64::from(mib) << 20, std::sync::atomic::Ordering::Relaxed);
}
/// Budget for either complete normal or specular image set: a quarter of the block textures'
/// budget, so raising `textureBudgetMiB` sharpens a pack's LabPBR maps along with its colours.
fn map_bytes(texture_budget: u64) -> u64 {
    texture_budget / 4
}
/// The budget the next resource load keeps a map set to: `pbrBudgetMiB` when set, else
/// [`map_bytes`] of the block textures' budget.
fn max_map_bytes() -> u64 {
    map_budget(
        TEXTURE_BUDGET.load(std::sync::atomic::Ordering::Relaxed),
        PBR_BUDGET.load(std::sync::atomic::Ordering::Relaxed),
    )
}
/// The side a sheet's LabPBR maps are laid out at, from its largest map and its colours' side,
/// for given budgets in bytes (`pbr_budget` 0 for unset). An explicit `pbrBudgetMiB` may keep
/// maps sharper than the colours; without it the maps never exceed them.
fn pbr_side(
    largest_map: u32,
    colour_side: u32,
    layers: u64,
    texture_budget: u64,
    pbr_budget: u64,
) -> u32 {
    let cap = if pbr_budget == 0 {
        largest_map.min(colour_side)
    } else {
        largest_map
    };
    side_within(cap, layers, map_budget(texture_budget, pbr_budget))
}
/// [`max_map_bytes`] for given budgets: `pbr_budget` in bytes, 0 for unset.
fn map_budget(texture_budget: u64, pbr_budget: u64) -> u64 {
    match pbr_budget {
        0 => map_bytes(texture_budget),
        bytes => bytes,
    }
}

impl Sprites {
    /// A sprite atlas retains the source used for this resource load.
    pub fn new(source: ResourceSource) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }
    /// Sprites that reuse textures decoded by an earlier launch, kept in a
    /// cache file in `root`.
    pub fn with_disk_cache(root: &ResourceRoot) -> Self {
        Self {
            source: root.block_source().clone(),
            disk: crate::sprite_cache::SpriteCache::open(root),
            ..Self::default()
        }
    }
    /// Keeps each of `names` on a layer of its own, never shared with an identical texture: the
    /// connected-texture rules that name them find their faces by layer, so a texture sharing it
    /// would be matched too (a tile a rule chains onto, and a model's transparent placeholder
    /// with the same pixels). Before the textures that bear these names are inserted.
    pub fn keep_apart(&mut self, names: impl IntoIterator<Item = String>) {
        self.apart.extend(names);
    }
    /// Write what this run decoded to the cache file.
    pub fn save_disk_cache(&mut self) {
        if let Some(disk) = &mut self.disk {
            disk.save();
        }
    }
    /// How many array layers the textures take.
    pub fn count(&self) -> usize {
        self.native.len()
    }
    /// `SpriteContents.computeTransparency(u0, v0, u1, v1)` is NONE: every texel under
    /// the quad's UV box is fully opaque in every frame, so the quad needs no alpha test.
    pub fn region_opaque(&self, layer: u32, uv: &[[f32; 2]; 4]) -> bool {
        if self.opaque[layer as usize] {
            return true;
        }
        let (side, frames, _) = &self.native[layer as usize];
        let [width, height] = self.shapes.get(&layer).copied().unwrap_or([*side; 2]);
        let side = *side as usize;
        let (width, height) = (width as usize, height as usize);
        let range = |axis: usize| {
            let lo = uv.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
            let hi = uv.iter().map(|p| p[axis]).fold(f32::NEG_INFINITY, f32::max);
            let clamp = |v: f32| (v.max(0.0) as usize).min(side);
            clamp((lo * side as f32).floor())..clamp((hi * side as f32).ceil())
        };
        // The frame's texels under the square's range: squaring repeats each, in order, so the
        // range's ends map to the ends of a contiguous run, and each texel is read once.
        let source = |r: std::ops::Range<usize>, extent: usize| match r.is_empty() {
            true => 0..0,
            false => {
                // In `u64`: a side past 65536 overflows these products in a 32-bit `usize`.
                let map = |i: usize| (i as u64 * extent as u64 / side as u64) as usize;
                map(r.start)..map(r.end - 1) + 1
            }
        };
        let (columns, rows) = (source(range(0), width), source(range(1), height));
        if columns.is_empty() || rows.is_empty() {
            return true;
        }
        let query = |prefix: &[u32]| {
            let stride = width + 1;
            // Grouped so neither difference underflows: each is a non-negative count of the
            // rows' texels left of `columns.end` and of `columns.start`, and the first covers the second.
            let non_opaque = (prefix[rows.end * stride + columns.end]
                - prefix[rows.start * stride + columns.end])
                - (prefix[rows.end * stride + columns.start]
                    - prefix[rows.start * stride + columns.start]);
            non_opaque == 0
        };
        if let Some(slot) = self.alpha_prefix.get(layer as usize) {
            let prefix = slot.get_or_init(|| build_non_opaque_prefix(frames, width, height));
            query(prefix)
        } else {
            query(&build_non_opaque_prefix(frames, width, height))
        }
    }
    /// Lay every layer out at one size: the largest texture's (resource packs
    /// may ship 32x, 64x... textures, like vanilla's stitched atlas), rounded
    /// up to a power of two and limited to the texture budget (`set_texture_budget`). Smaller
    /// textures are scaled up by whole pixels, so UVs stay per layer.
    #[horizon_mod_api_macros::replaceable]
    pub fn finish(&mut self) {
        self.lay_out(true);
    }
    /// [`Sprites::finish`] for a server, which draws nothing: the layers'
    /// size, but neither their pixels nor the animations' frames.
    pub fn finish_without_pixels(&mut self) {
        self.lay_out(false);
    }
    fn lay_out(&mut self, pixels: bool) {
        let budget = TEXTURE_BUDGET.load(std::sync::atomic::Ordering::Relaxed);
        self.lay_out_with_budget(pixels, budget);
    }
    fn lay_out_with_budget(&mut self, pixels: bool, budget: u64) {
        // Prefetched textures nothing inserted, and baking-time alpha tables.
        self.ready = Default::default();
        self.ready_bytes = 0;
        for slot in &mut self.alpha_prefix {
            *slot = std::sync::OnceLock::new();
        }
        let layers = self.native.len().max(1) as u64;
        let largest = self.native.iter().map(|n| n.0).max().unwrap_or(SPRITE_SIZE);
        self.minimum_size = self.native.iter().map(|n| n.0).min().unwrap_or(SPRITE_SIZE);
        let size = side_within_mipped(largest, layers, budget);
        if pixels {
            log::info!(
                "Horizon: block sprites: {layers} layers at {size} px (largest {largest} px, budget {} MiB)",
                budget >> 20
            );
        }
        if !pixels {
            self.pixels = Vec::new();
            self.oversized_pixels.clear();
            self.animations = Vec::new();
            self.pbr.clear();
            self.size = size;
            return;
        }
        let layer_count = self.native.len();
        let layer_bytes = size as usize * size as usize * 4;
        self.pixels.clear();
        self.pixels.reserve_exact(layer_count * layer_bytes);
        self.oversized_pixels.clear();
        // Only the frame each layer shows first is made at the layers' size, streamed directly
        // into `self.pixels` without intermediate per-layer allocations. Layers whose native edge
        // exceeds the chosen array edge keep their native first frame in `self.oversized_pixels`
        // for CPU pixel readback (`block_sprites::sprite_pixels`). Animations keep their frames as
        // decoded (shared, not copied); the animator makes them at its own edge and charges what
        // it builds first (`gfx::animate`).
        for (layer, (from, frames, initial)) in self.native.iter().enumerate() {
            let frame = &frames[*initial];
            match self.shapes.get(&(layer as u32)) {
                Some(&[w, h]) => {
                    region_layer_into(frame, w, [0, 0, w, h], size, &mut self.pixels);
                    if *from > size {
                        let mut native = Vec::with_capacity(*from as usize * *from as usize * 4);
                        region_layer_into(frame, w, [0, 0, w, h], *from, &mut native);
                        self.oversized_pixels.insert(layer as u32, native);
                    }
                }
                None if *from == size => self.pixels.extend_from_slice(frame),
                None => {
                    resample_into(frame, *from, size, &mut self.pixels);
                    if *from > size {
                        self.oversized_pixels.insert(layer as u32, frame.clone());
                    }
                }
            }
        }
        for animation in &mut self.animations {
            let layer = animation.layer;
            animation.frames = AnimationFrames::Raw(Arc::clone(&self.native[layer as usize].1));
            animation.shape = self.shapes.get(&layer).copied();
        }
        self.size = size;
        self.normals.clear();
        self.specular.clear();
        let largest_map = self.pbr.values().flatten().flatten().map(|m| m.0).max();
        self.pbr_size = largest_map.map_or(SPRITE_SIZE, |l| {
            pbr_side(
                l,
                size,
                layers,
                TEXTURE_BUDGET.load(std::sync::atomic::Ordering::Relaxed),
                PBR_BUDGET.load(std::sync::atomic::Ordering::Relaxed),
            )
        });
        if largest_map.is_some() {
            let pbr_size = self.pbr_size;
            log::info!("Horizon: LabPBR maps at {pbr_size} px, {layers} layers");
            // Only each layer's initial frame is made at the shared size here, streamed directly
            // into pre-reserved buffers. Animations share the companion frames as stored without
            // moving `self.pbr` out, so repeated layouts keep every map aligned with its layer.
            let map_layer_bytes = pbr_size as usize * pbr_size as usize * 4;
            self.normals.reserve_exact(layer_count * map_layer_bytes);
            self.specular.reserve_exact(layer_count * map_layer_bytes);
            let no_maps: [Option<(u32, Arc<Vec<Vec<u8>>>)>; 2] = [None, None];
            for (layer, (_, _, initial)) in self.native.iter().enumerate() {
                let maps = self.pbr.get(&(layer as u32)).unwrap_or(&no_maps);
                for (map, (out, none)) in maps.iter().zip([
                    (&mut self.normals, FLAT_NORMAL),
                    (&mut self.specular, NO_SPECULAR),
                ]) {
                    match map {
                        Some((from, frames)) => {
                            let initial = *initial % frames.len();
                            resample_into(&frames[initial], *from, pbr_size, out);
                        }
                        None => {
                            let start = out.len();
                            out.resize(start + map_layer_bytes, 0);
                            if none != [0, 0, 0, 0] {
                                for px in out[start..].as_chunks_mut::<4>().0 {
                                    *px = none;
                                }
                            }
                        }
                    }
                }
            }
            for animation in &mut self.animations {
                animation.materials = match self.pbr.get(&animation.layer) {
                    Some(maps) => maps
                        .each_ref()
                        .map(|map| map.as_ref().map(|(_, frames)| Arc::clone(frames))),
                    None => [None, None],
                };
            }
        } else {
            for animation in &mut self.animations {
                animation.materials = [None, None];
            }
        }
    }
    /// Give a decoded texture its layer (or the one an identical still has).
    #[horizon_mod_api_macros::replaceable]
    fn register(&mut self, name: &str, decoded: crate::sprite_cache::Decoded) -> Result<u32> {
        let frame_bytes = decoded.heap_bytes();
        let Decoded {
            side,
            frame_size,
            frames,
            animation: animation_text,
            strategy,
            alpha_cutoff_bias,
            has_transparent,
            opaque,
            translucent,
        } = decoded;
        let animation = animation_text
            .as_deref()
            .map(AnimationMetadata::from_json)
            .transpose()?;
        let count = frames.len() as u32;
        let bytes = native_colour_bytes(frame_bytes, animation.as_ref(), frames.len());
        let layer = u32::try_from(self.native.len())?;
        let pbr = match name.split_once(':') {
            Some(_) if labpbr_maps() => {
                let path = crate::atlas_sources::texture_resource(name, "textures");
                ["_n", "_s"].map(|suffix| {
                    pbr_map(&self.source, &path, suffix, count, animation.as_ref())
                        .map(|(side, frames)| (side, Arc::new(frames)))
                })
            }
            None if labpbr_maps() && !name.starts_with("fusion/") => ["_n", "_s"].map(|suffix| {
                pbr_map(&self.source, name, suffix, count, animation.as_ref())
                    .map(|(side, frames)| (side, Arc::new(frames)))
            }),
            _ => [None, None],
        };
        let settings = crate::mipmap::Settings {
            native_size: side,
            strategy,
            alpha_cutoff_bias,
            has_transparent,
            // Custom Item Textures' ids are all item textures.
            item: name.starts_with("horizon_cit:")
                || name
                    .split_once(':')
                    .is_some_and(|(_, p)| p.starts_with("item/")),
            dither_cutouts: crate::mipmap::dither_cutouts(),
        };
        let still =
            (animation.is_none() && frames.len() == 1 && !self.apart.contains(name)).then(|| {
                use std::hash::{Hash, Hasher};
                let mut frame = std::collections::hash_map::DefaultHasher::new();
                hash_square(&frames[0], frame_size, &mut frame);
                let mut maps = std::collections::hash_map::DefaultHasher::new();
                pbr.hash(&mut maps);
                StillKey {
                    frame: frame.finish(),
                    pbr: maps.finish(),
                    side,
                    settings: [
                        settings.strategy as u32,
                        settings.alpha_cutoff_bias.to_bits(),
                    ],
                    flags: [settings.has_transparent, settings.item, opaque, translucent],
                }
            });
        if let Some(&same) = still.as_ref().and_then(|k| self.still.get(k)) {
            self.layers.insert(name.to_owned(), same);
            return Ok(same);
        }
        if frame_bytes > self.memory.native - self.native_bytes {
            return Err("sprite exceeds the remaining native colour sprite budget".into());
        }
        if bytes > self.memory.native - self.native_bytes {
            return Err(
                "sprite animation exceeds the remaining native colour sprite budget".into(),
            );
        }
        // Past what the renderer draws from, a texture no plan foresaw shows missing too
        // (with room for the missing texture's own layer).
        if self.full() {
            let layer = self.overflow_layer();
            self.layers.insert(name.to_owned(), layer);
            self.dropped.insert(name.to_owned());
            return Ok(layer);
        }
        let clip = animation
            .as_ref()
            .map(|m| m.clip(count))
            .transpose()?
            .flatten();
        self.native_bytes += bytes;
        if let Some(key) = still {
            self.still.insert(key, layer);
        }
        let mut initial = 0;
        if let Some(clip) = clip {
            initial = clip.sample(0).frame as usize;
            self.animations.push(SpriteAnimation {
                layer,
                frames: AnimationFrames::Raw(frames.clone()),
                clip: Arc::new(clip),
                materials: [None, None],
                shape: (frame_size != [side, side]).then_some(frame_size),
            });
        }
        self.mips.push(settings);
        self.opaque.push(opaque);
        self.translucent.push(translucent);
        if pbr.iter().any(Option::is_some) {
            self.pbr.insert(layer, pbr);
        }
        self.layers.insert(name.to_owned(), layer);
        self.native.push((side, frames, initial));
        self.alpha_prefix.push(std::sync::OnceLock::new());
        self.native_charges.push(bytes);
        if frame_size != [side, side] {
            self.shapes.insert(layer, frame_size);
        }
        Ok(layer)
    }
}

include!("sprites/loading.rs");

#[cfg(test)]
pub(crate) fn test_animation(size: u32, layer: u32) -> SpriteAnimation {
    test_clip(size, layer, r#"{"frametime":1,"frames":[0,1]}"#)
}
#[cfg(test)]
pub(crate) fn test_clip(size: u32, layer: u32, metadata: &str) -> SpriteAnimation {
    let frame = |blue: u8| {
        (0..size * size)
            .flat_map(|i| [(i % size) as u8, (i / size) as u8, blue, 255])
            .collect()
    };
    test_frames(layer, vec![frame(0), frame(99)], metadata)
}
#[cfg(test)]
pub(crate) fn test_frames(layer: u32, frames: Vec<Vec<u8>>, metadata: &str) -> SpriteAnimation {
    let metadata = AnimationMetadata::from_json(metadata).unwrap();
    SpriteAnimation {
        layer,
        clip: Arc::new(metadata.clip(frames.len() as u32).unwrap().unwrap()),
        frames: AnimationFrames::Raw(Arc::new(frames)),
        materials: [None, None],
        shape: None,
    }
}

#[cfg(test)]
pub(crate) fn test_material_frames(
    frames: Vec<Vec<u8>>,
    metadata: &str,
    materials: [Option<Vec<Vec<u8>>>; 2],
) -> SpriteAnimation {
    let mut animation = test_frames(0, frames, metadata);
    animation.materials = materials.map(|m| m.map(Arc::new));
    animation
}

#[cfg(test)]
mod png_size_tests;
#[cfg(test)]
mod tests;
