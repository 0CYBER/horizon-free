//! A shader pack's post-processing over Horizon's own world (spec 2.1 rows 4, 6, 8, 9; 6.1; 6.2;
//! 6.4): the world renders into its own target as with a resolution scale, its colour becomes
//! colortex0 and its depth `depthtex0`, then the pack's `prepare`, `deferred`, `composite` and
//! `final` programs run in order, and `final` draws onto the screen under the hand and HUD.
//! Gbuffers programs come later; until then the pack's composites read Horizon's picture.
//!
//! Every colortex buffer a program reads or writes has two textures, A and B. Programs read
//! "main" and write "alt", and each buffer a program wrote flips afterwards (6.1.6). Every
//! frame starts with A as "main". A cleared buffer has both textures cleared then (Iris 1.11.7
//! reads and blends onto the clear value where a program leaves pixels, probed with a pack of our
//! own). A buffer that is not cleared reads back what was written last (OQ-8): when the last
//! frame ended on B, B is copied to A, and B keeps what was last written into it, which is what
//! a write leaves alone or blends onto there (a model that fits Iris 1.11.7's values in probe
//! packs of our own). The copy is omitted only where the pack can't observe it (`history_copies`).
//! Pack buffers store rows as GL does (row 0 at the bottom: the translator negates clip y), so
//! the world is copied in upside down, and its reverse-Z depth becomes GL window depth.

use std::collections::HashMap;

use glam::{DMat4, DVec3};
use horizon_shaders::{BUFFERS, Format, Group, Kind, Post, SHADOW_COLORS};
use smallvec::SmallVec;

use super::mod_pipelines::DepthConvention;
use super::native_pack::checked;
use super::pack_draw::DrawUniforms;
use super::pack_entities::{PROGRAMS, PackEntities};
use super::pack_images;
use super::pack_sky::PackSky;
use super::pack_textures;
use super::pack_uniforms::{self, FrameUniforms, PackInputs};
use super::upload_cache::UploadCache;

mod blend_capability;
#[cfg(test)]
mod blend_capability_tests;
mod executor;
mod indirect;
mod mod_bindings;
mod packed;
mod plan;
mod programs;
mod sky;

pub use mod_bindings::{ModFrame, WorldBoundary};

mod build;
mod compile;
mod flip_carry;
mod gpu_helpers;
mod passes;
mod run;
mod targets;
mod terrain;

use build::*;
pub(super) use compile::CompileProgress;
use compile::*;
use gpu_helpers::*;
use terrain::can_share_terrain_pass;
#[cfg(test)]
pub(super) use terrain::terrain_tables;
pub(super) use terrain::{Geometry, TerrainDraw, TerrainList, block_ids};

#[cfg(test)]
mod indirect_tests;

#[cfg(test)]
mod history_reset_tests;

#[cfg(test)]
mod world_target_tests;

#[cfg(test)]
mod celestial_blend_tests;

#[cfg(test)]
mod higher_shadowcolor_tests;

#[cfg(test)]
mod shadow_image_tests;

#[cfg(test)]
mod single_side_tests;

#[cfg(test)]
mod mixed_size_tests;

#[cfg(test)]
mod sky_disc_blend_tests;

#[cfg(test)]
mod missing_terrain_tests;

mod image_formats;
use image_formats::{binds_as, image_format, storage_formats_of};
#[cfg(test)]
mod full_outputs_tests;
#[cfg(test)]
mod shadow_faces_tests;

#[cfg(test)]
mod r11f_image_tests;
#[cfg(test)]
mod storage_format_tests;

#[cfg(test)]
mod work_group_fold_tests;

#[cfg(test)]
mod forced_flip_tests;

#[cfg(test)]
mod weather_depth_tests;

#[cfg(test)]
mod float_into_integer_tests;

#[cfg(test)]
mod custom_type_tests;

#[cfg(test)]
mod sky_depth_tests;

#[cfg(test)]
mod depth_copy_tests;

#[cfg(test)]
mod end_fan_tests;

#[cfg(test)]
mod runtime_length_tests;

#[cfg(test)]
mod translucent_color_tests;

#[cfg(test)]
mod noise_resolution_tests;

/// The texture behind a pack sampler name.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Color(usize),
    Depth,
    /// `depthtex1`: depth without translucent terrain (a copy taken before it).
    Depth1,
    /// `depthtex2`: depth without translucent terrain and without the first-person hand.
    Depth2,
    Noise,
    /// A 1×1 stand-in for names this slice does not provide yet.
    Dummy,
    /// A 1×1 flat normal (128, 128, 255) stand-in when no normal map is present.
    Normals,
    /// A 1×1 black (0, 0, 0, 0) stand-in when no specular map is present.
    Specular,
    /// `texture.<stage>.<name>`: the pack's own texture, filtered and wrapped as its
    /// `.mcmeta` says.
    Custom {
        index: usize,
        blur: bool,
        clamp: bool,
    },
    /// `image.<name>` through its sampler name.
    Image(usize),
    /// A 1×1 depth of 1.0 behind a comparison sampler, until shadow maps exist: no shadow.
    Shadow,
    /// The block atlas (pack_atlas.rs), in gbuffers programs.
    Atlas,
    Lightmap,
    /// `shadowtex0`/`shadowtex1` (6.3), with depth comparison (`sampler2DShadow`) or not.
    ShadowDepth(usize, bool),
    /// `shadowcolor0/1` read outside the shadow programs (in them they are `Color`).
    ShadowColor(usize),
    /// The boats' water patches' depth (`horizon_shaders::WATER_MASK`), for translucent terrain.
    WaterMask,
    /// Auxiliary depth target declared by a mod's `PackBinding::depth_target`, allocated lazily.
    ModDepth(usize),
}

#[derive(Clone)]
struct Binding {
    source: Source,
    binding: u32,
    /// A filtering sampler (the texture is filterable).
    filtering: bool,
    /// The view's dimension: 2D, or 1D and 3D for custom textures and their stand-ins.
    dimension: wgpu::TextureViewDimension,
    /// Where this texture's sampler object is bound: the first texture of each kind binds it
    /// (`binding + 1`), the others share it (devices have as few as 16 sampler slots).
    sampler: u32,
    /// A `texture.<stage>.<name>` of the atlas's normal or specular map: its pass reads the
    /// material maps (`Pass::material_maps`) though it draws no geometry.
    atlas_map: bool,
}

/// The sampler objects a pass binds, one slot per kind it uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SamplerKind {
    Linear,
    Nearest,
    Repeat,
    NearestRepeat,
    /// The block atlas: nearest texels, blended between the two nearest levels, in every Texture
    /// Filtering mode (`atlas_sampler_descriptor`).
    Atlas,
    /// colortex buffers: linear, blended between the two nearest levels.
    Buffer,
    Comparison,
}

impl SamplerKind {
    fn of(source: Source, filtering: bool) -> Self {
        match source {
            Source::Color(_) | Source::ShadowColor(_) | Source::Dummy if !filtering => {
                Self::Nearest
            }
            Source::Depth
            | Source::Depth1
            | Source::Depth2
            | Source::ShadowDepth(_, false)
            | Source::WaterMask
            | Source::ModDepth(_) => Self::Nearest,
            Source::Noise => Self::Repeat,
            Source::Shadow | Source::ShadowDepth(_, true) => Self::Comparison,
            // Blocks look as the game draws them: nearest texels in every Texture Filtering mode
            // (#25565). Between levels, Iris 1.11.7 blends `gtexture`'s two nearest (our probe
            // packs, #9307: a read at level 1.25 is levels 1 and 2 mixed 3:1).
            Source::Atlas if filtering => Self::Atlas,
            Source::Atlas | Source::Normals | Source::Specular => Self::NearestRepeat,
            Source::Image(_) if filtering => Self::Linear,
            Source::Image(_) => Self::Nearest,
            Source::Custom { blur, clamp, .. } => match (blur && filtering, clamp) {
                (true, true) => Self::Linear,
                (false, true) => Self::Nearest,
                (true, false) => Self::Repeat,
                (false, false) => Self::NearestRepeat,
            },
            // Iris 1.11.7 blends a buffer's two nearest mipmap levels (our probe packs, #9307:
            // every colortex read at levels 1.25 and 2.5 in composite and final).
            Source::Color(_) => Self::Buffer,
            Source::ShadowColor(_) | Source::Dummy | Source::Lightmap => Self::Linear,
        }
    }

    fn binding_type(self) -> wgpu::SamplerBindingType {
        match self {
            Self::Linear | Self::Repeat | Self::Atlas | Self::Buffer => {
                wgpu::SamplerBindingType::Filtering
            }
            Self::Nearest | Self::NearestRepeat => wgpu::SamplerBindingType::NonFiltering,
            Self::Comparison => wgpu::SamplerBindingType::Comparison,
        }
    }
}

/// Points every sampler object of `module` at the slot `slot` gives its binding, so that
/// samplers sharing a slot become one variable (two variables may not share a binding).
fn share_samplers(module: &mut naga::Module, slot: &HashMap<u32, u32>) {
    let mut first = HashMap::new();
    let mut same = HashMap::new();
    for (h, g) in module.global_variables.iter_mut() {
        let Some(b) = g.binding.as_mut() else {
            continue;
        };
        if !matches!(module.types[g.ty].inner, naga::TypeInner::Sampler { .. }) {
            continue;
        }
        let Some(&to) = slot.get(&b.binding) else {
            continue;
        };
        b.binding = to;
        match first.entry(to) {
            std::collections::hash_map::Entry::Occupied(e) => _ = same.insert(h, *e.get()),
            std::collections::hash_map::Entry::Vacant(e) => _ = e.insert(h),
        }
    }
    if same.is_empty() {
        return;
    }
    let fix = |expressions: &mut naga::Arena<naga::Expression>| {
        for (_, e) in expressions.iter_mut() {
            if let naga::Expression::GlobalVariable(g) = e
                && let Some(&to) = same.get(g)
            {
                *g = to;
            }
        }
    };
    for (_, f) in module.functions.iter_mut() {
        fix(&mut f.expressions);
    }
    for ep in &mut module.entry_points {
        fix(&mut ep.function.expressions);
    }
}

/// The sky's geometry and the programs that draw it: `gbuffers_skybasic` (disc, sunset, stars,
/// void) and `gbuffers_skytextured` (sun, moon), each with its fallbacks. A part without a
/// program is Horizon's own.
struct Sky {
    geometry: PackSky,
    basic: Option<Pass>,
    textured: Option<Pass>,
}

/// Which part of the entity passes runs at a frame step: opaque/early before deferred (`Early`),
/// `PreWater` (`gbuffers_beaconbeam`, `gbuffers_entities_translucent`) after deferred but before
/// `gbuffers_water` so underwater beams and entities are not occluded by water depth writes, and
/// `Late` after `gbuffers_water`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntityPhase {
    Early,
    PreWater,
    Late,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranslucentStep {
    PreWaterEntities,
    WaterTerrain,
    LateEntities,
}

/// Production draw order inside [`PackPost::draw_translucent`]: `gbuffers_beaconbeam` runs
/// before translucent water writes depth so underwater beams remain visible (#20345).
const TRANSLUCENT_STEPS: [TranslucentStep; 3] = [
    TranslucentStep::PreWaterEntities,
    TranslucentStep::WaterTerrain,
    TranslucentStep::LateEntities,
];

/// Entities, block entities, translucent entity parts and particles a pack draws
/// (`pack_entities::ENTITY`... order), after terrain or, `late`, after deferred; Horizon draws
/// the others.
struct Entities {
    geometry: PackEntities,
    passes: [Option<Pass>; PROGRAMS],
    late: [bool; PROGRAMS],
    /// What draws entities and block entities into the shadow map (2.4).
    shadow: [Option<Pass>; 2],
    /// Only the player, only block entities that emit light (3.2).
    only: (bool, bool),
}

impl Entities {
    /// Whether a gbuffers program draws some of them (else only the shadow pass does).
    fn drawn(&self) -> bool {
        self.passes.iter().any(Option::is_some)
    }
}

/// What an image binds: an ordinary or shadow buffer's current side, or one of the pack's.
#[derive(Clone, Copy, PartialEq)]
enum Image {
    Color(usize),
    Shadow(usize),
    Custom(usize),
    /// The copy of a buffer or a pack image taken before a dispatch, which its loads read.
    ColorBefore(usize),
    ShadowBefore(usize),
    CustomBefore(usize),
    /// An image no `image.*` gives: its stand-in of the declared format and dimension
    /// (`pack_images::StandIn`).
    StandIn(wgpu::TextureFormat, wgpu::TextureViewDimension),
}

impl Image {
    fn buffer(self) -> Option<usize> {
        match self {
            Image::Color(b) => Some(b),
            _ => None,
        }
    }
}

/// The buffers and the pack images (masks) `images` read as copies taken before a dispatch.
fn befores(images: &[(u32, Image)]) -> (u16, u64) {
    images
        .iter()
        .fold((0, 0), |(colors, customs), i| match i.1 {
            Image::ColorBefore(b) => (colors | 1 << b, customs),
            Image::CustomBefore(k) => (colors, customs | 1 << k),
            _ => (colors, customs),
        })
}

/// The color buffers of `images`, as a mask.
fn image_buffers(images: &[(u32, Image)]) -> u16 {
    images
        .iter()
        .filter_map(|i| i.1.buffer())
        .fold(0, |m, b| m | 1 << b)
}

/// The base format exposes two shadow colour images, independently of program group.
fn shadow_image(name: &str) -> Option<usize> {
    match name {
        "shadowcolorimg0" => Some(0),
        "shadowcolorimg1" => Some(1),
        _ => None,
    }
}

fn shadow_images(images: &[(u32, Image)]) -> u16 {
    images.iter().fold(0, |mask, (_, image)| match image {
        Image::Shadow(n) | Image::ShadowBefore(n) => mask | 1 << n,
        _ => mask,
    })
}

/// A sampler sharing an image reads a copy; lowered compute image loads do too.
fn shadow_copies(pass: &Pass) -> u16 {
    let sampled = pass
        .samplers
        .iter()
        .fold(0, |mask, sampler| match sampler.source {
            Source::ShadowColor(n) => mask | 1 << n,
            Source::Color(n) if pass.group.shadow() => mask | 1 << n,
            _ => mask,
        });
    pass.images.iter().fold(0, |mask, (_, image)| match image {
        Image::Shadow(n) if sampled & 1 << n != 0 => mask | 1 << n,
        Image::ShadowBefore(n) => mask | 1 << n,
        _ => mask,
    })
}

/// The format of the sink of passes that write only images.
const SINK: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// What packs use of the device beyond drawing. OpenGL ES and older drivers lack some of it: a
/// program that needs what is missing is skipped with a note, and the game runs on without it.
#[derive(Clone, Copy)]
struct Gpu {
    compute: bool,
    indirect: bool,
    /// Images and storage buffers written by fragment shaders.
    fragment_storage: bool,
    /// Storage read and written by vertex shaders (a geometry stage).
    vertex_storage: bool,
    /// `clear_texture`; without it images are cleared by copying zeros.
    clear: bool,
    adapter_formats: bool,
}

impl Gpu {
    fn of(adapter: &wgpu::Adapter, features: wgpu::Features) -> Self {
        use wgpu::DownlevelFlags as D;
        let flags = adapter.get_downlevel_capabilities().flags;
        let mut gpu = Gpu {
            compute: flags.contains(D::COMPUTE_SHADERS),
            indirect: flags.contains(D::INDIRECT_EXECUTION),
            fragment_storage: flags.contains(D::FRAGMENT_WRITABLE_STORAGE),
            vertex_storage: flags.contains(D::VERTEX_STORAGE)
                && features.contains(wgpu::Features::VERTEX_WRITABLE_STORAGE),
            clear: features.contains(wgpu::Features::CLEAR_TEXTURE),
            adapter_formats: features
                .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES),
        };
        // `HORIZON_SHADER_PACK_WITHOUT=compute,indirect,fragment-storage,vertex-storage,clear` tries the
        // fallbacks on a device that has it all.
        let without = std::env::var("HORIZON_SHADER_PACK_WITHOUT").unwrap_or_default();
        for w in without.split(',') {
            match w.trim() {
                "compute" => gpu.compute = false,
                "indirect" => gpu.indirect = false,
                "fragment-storage" => gpu.fragment_storage = false,
                "vertex-storage" => gpu.vertex_storage = false,
                "clear" => gpu.clear = false,
                _ => {}
            }
        }
        gpu
    }

    /// Whether textures of `format` can be bound as images.
    fn storable(
        self,
        adapter: &wgpu::Adapter,
        format: wgpu::TextureFormat,
        features: wgpu::Features,
    ) -> bool {
        let usages = if self.adapter_formats {
            adapter.get_texture_format_features(format).allowed_usages
        } else {
            format.guaranteed_format_features(features).allowed_usages
        };
        (self.compute || self.fragment_storage)
            && usages.contains(wgpu::TextureUsages::STORAGE_BINDING)
    }

    /// The stages that may bind images and storage buffers.
    fn storage_stages(self) -> wgpu::ShaderStages {
        let mut stages = wgpu::ShaderStages::NONE;
        if self.compute {
            stages |= wgpu::ShaderStages::COMPUTE;
        }
        if self.fragment_storage {
            stages |= wgpu::ShaderStages::FRAGMENT;
        }
        if self.vertex_storage {
            stages |= wgpu::ShaderStages::VERTEX;
        }
        stages
    }
}

/// A pass's pipeline: a draw, or a compute dispatch. Its slot is filled when the pack's
/// pipelines are compiled (`compile`), all of them at once once the pack is laid out.
#[derive(Clone)]
enum Pipeline {
    Render(Slot<wgpu::RenderPipeline>),
    Compute {
        pipeline: Slot<wgpu::ComputePipeline>,
        /// `workGroups`, else `workGroupsRender` and the local size.
        groups: Option<[u32; 3]>,
        render: [f32; 2],
        local: [u32; 3],
        indirect: Option<indirect::Dispatch>,
    },
}

#[derive(Clone)]
struct Pass {
    name: String,
    group: Group,
    pipeline: Pipeline,
    /// The same program as vanilla blends the sky's parts (`PostProgram::vanilla_sky_blends`):
    /// without blending for the disc and the void, then with `STARS_BLEND` for the stars.
    sky_parts: Option<[Slot<wgpu::RenderPipeline>; 2]>,
    /// The entity program without colour writes, for the boats' water patches
    /// (`RenderTypes.waterMask`: depth only, so no water shows inside a hull).
    water_mask: Option<Slot<wgpu::RenderPipeline>>,
    /// The beam program without depth writes, for the beams' translucent glow
    /// (`RenderTypes.beaconBeam(true)`); the opaque core keeps the program's own pipeline. The
    /// block program's also blends, for banner patterns (`ExtraPipeline::TranslucentPart`).
    no_depth_write: Option<Slot<wgpu::RenderPipeline>>,
    text_offset: Option<Slot<wgpu::RenderPipeline>>,
    /// Optional `[depth_prepass, early_depth_shaded]` pipeline pair for opaque terrain programs
    /// with `Statement::Kill`. Both slots must be filled before use; if
    /// either is refused by the driver, `draw_terrain_part` falls back to `self.pipeline`.
    depth_prepass: Option<[Slot<wgpu::RenderPipeline>; 2]>,
    layout: wgpu::BindGroupLayout,
    ubo: wgpu::Buffer,
    uploaded_block: UploadCache,
    block: Vec<u8>,
    /// Shader-declared defaults must survive a reset of the mutable upload block.
    initial_block: Vec<u8>,
    /// (index into `pack_uniforms::NAMES`, declared type, offset).
    uniforms: Vec<(Option<usize>, String, u32)>,
    /// Mod-declared per-frame uniforms (`ModUniformStore` slot, GLSL type, byte offset).
    mod_uniforms: Vec<(usize, String, u32)>,
    samplers: Vec<Binding>,
    /// (location, buffer) of each output that reaches a buffer.
    writes: Vec<(u32, usize)>,
    /// Buffers flipped after the pass.
    flip: u16,
    /// `hz_depth_linear`: which of the depth samplers a plain sampler reads filter.
    depth_linear: [f32; 4],
    /// Buffers sampled, for the bind group cache key.
    reads: u16,
    /// Buffers read through global shadow names, including storage images.
    shadow_reads: u16,
    /// Buffers written.
    written: u16,
    /// Buffers whose mip chain is regenerated right before it (6.1.7).
    mipmaps: u16,
    /// Buffers this pass may read beyond mip level 0 (or query via `NumLevels`).
    mip_reads: u16,
    /// Reads the per-draw block (`DrawUniforms`).
    draw: bool,
    /// What `texture` reads instead of the block atlas.
    atlas: Option<wgpu::TextureView>,
    material_maps: bool,
    /// Draws the shared atlas's geometry: `normals` and `specular` are its paged maps
    /// (`PackPost::set_paged_maps`), as its programs were translated to read them.
    paged: bool,
    /// Reads `mc_Entity`'s table (`PackPost::block_ids`).
    ids: bool,
    /// Bind groups by the sides read (bits 0–15), the buffers whose mip chain is current (bits
    /// 16–31) and the shadowcolor sides read (bits 32–33).
    groups: HashMap<u64, wgpu::BindGroup>,
    /// The same for End portal draws, with `end_portal.png` bound as the atlas.
    portal_groups: HashMap<u64, wgpu::BindGroup>,
    /// Separate UBO for End portal draws so `portal_group` writes the cropped portal texture's
    /// `atlasSize` without overwriting the entity pass's `ubo`.
    portal_ubo: Option<(wgpu::Buffer, UploadCache)>,
    /// (binding, target) of each image: for a buffer, the side its sampler reads.
    images: Vec<(u32, Image)>,
    /// Binds the pack's storage buffers in set 4.
    buffers: bool,
    /// Buffers both sampled and bound as images: sampled from a copy taken first, as wgpu binds
    /// a texture one way per pass.
    copies: u16,
    /// Compute programs dispatched before this pass.
    compute: Vec<Pass>,
    /// Writes no buffer, only images: draws into `Targets::sink`.
    sink: bool,
    /// Instances to draw for a geometry stage folded into the vertex stage; 0 without one.
    geometry: u32,
    /// The pack's images (bit n: `image.*` n) this pass samples and stores: sampled from a copy
    /// taken just before it.
    image_copies: u64,
    /// The pack's images a compute pass's loads read as they were before it: copied first.
    snapshots: u64,
    /// `scale.<program>` (scale, offset x, offset y): the pass draws only that part of its
    /// buffers and keeps the rest.
    viewport: Option<[f32; 3]>,
    /// Bitmask of `@location(k)` outputs (`k < 32`) statically proven to overwrite every pixel
    /// without blending when `viewport.is_none()` (4-channel targets with `ColorWrites::ALL`, or
    /// non-storage float/normalized 3-channel RGB targets with `ColorWrites::COLOR` whose alpha
    /// stays `1.0` via `LoadOp::Clear(wgpu::Color::BLACK)`).
    overwrite_locations: u32,
}

impl Pass {
    fn bind_render_groups(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        group: &wgpu::BindGroup,
        buffers: &pack_images::Buffers,
    ) {
        rp.set_bind_group(0, group, &[]);
        if self.buffers
            && let Some(g) = &buffers.group
        {
            rp.set_bind_group(4, g, &[]);
        }
    }

    fn can_overwrite(&self, location: u32) -> bool {
        self.viewport.is_none()
            && location < 32
            && (self.overwrite_locations & (1u32 << location)) != 0
    }

    /// Back to the uniform values the pass was made with, and no bind groups.
    fn reset_history(&mut self) {
        self.block.clone_from(&self.initial_block);
        self.uploaded_block.invalidate();
        if let Some((_, uploaded)) = &mut self.portal_ubo {
            uploaded.invalidate();
        }
        self.groups.clear();
        self.portal_groups.clear();
        for compute in &mut self.compute {
            compute.reset_history();
        }
    }

    fn render(&self) -> &wgpu::RenderPipeline {
        match &self.pipeline {
            Pipeline::Render(p) => p.get().expect("compiled with its pack"),
            Pipeline::Compute { .. } => unreachable!("a compute pass draws nothing"),
        }
    }

    fn depth_prepass_pipelines(&self) -> Option<(&wgpu::RenderPipeline, &wgpu::RenderPipeline)> {
        let [pre, shaded] = self.depth_prepass.as_ref()?;
        Some((pre.get()?, shaded.get()?))
    }
}

/// One side of a buffer with mipmaps.
struct Mips {
    /// Every level, for sampling.
    all: wgpu::TextureView,
    /// From the second level down: its attachment, a bind group over the level above, and
    /// whether the level above has even width and height (`DownPipelines::even`).
    levels: Vec<(wgpu::TextureView, wgpu::BindGroup, bool)>,
}

/// Downsampling pipelines for one mipmapped format: one-tap hardware bilinear for even-by-even
/// source levels, and the exact weighted box filter for odd source dimensions.
struct DownPipelines {
    even: wgpu::RenderPipeline,
    odd: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

/// The picture a pack's `final` draws at the world's size while the window is another: it is
/// copied onto the window once, after the pack's passes, as the game's own post pass does
/// without a pack.
struct FinalTarget {
    size: [u32; 2],
    view: wgpu::TextureView,
}

struct Targets {
    size: [u32; 2],
    /// A and B of each buffer used.
    color: [Option<[wgpu::TextureView; 2]>; BUFFERS],
    depth: wgpu::TextureView,
    depth_texture: wgpu::Texture,
    /// Pre-translucent depth for `depthtex1`, also serving `depthtex2` without a shader hand.
    depth1: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// `depthtex2`, when a program after the hand reads it without the hand.
    depth2: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// The boats' water patches' depth, when translucent terrain reads it (`Source::WaterMask`).
    water_mask: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// Lazy shared auxiliary depth targets declared by mod `PackBinding`s (`Source::ModDepth`).
    mod_depths: Vec<Option<(wgpu::Texture, wgpu::TextureView)>>,
    /// Both sides' mip chains of the buffers with mipmaps (`color` is their first level).
    mips: [Option<[Mips; 2]>; BUFFERS],
    /// Where a pass that both samples and stores a buffer samples it from.
    scratch: [Option<wgpu::TextureView>; BUFFERS],
    /// Each buffer's size: the render size, or its `size.buffer`.
    sizes: [[u32; 2]; BUFFERS],
    /// The attachment of passes that write only images.
    sink: wgpu::TextureView,
}

/// What a pack's gbuffers programs read and draw from the game's world.
#[derive(Clone)]
pub(super) struct World<'a> {
    /// The block atlas and its size.
    pub atlas: Option<(wgpu::TextureView, [u32; 2])>,
    /// Each sprite's place for storage-backed programs (`PackAtlas::rects_table`);
    /// empty when attributes supply the material instead.
    pub sprite_rects: &'a [u32],
    pub material_maps: Option<[wgpu::TextureView; 2]>,
    pub lightmap: wgpu::TextureView,
    /// Terrain's geometry, when the pack draws it.
    pub terrain: Option<Geometry<'a>>,
    /// Per source block state: its model material id, then its fluid material id.
    pub block_ids: &'a [i32],
    /// The atlas of the sun and moon's sprites.
    pub celestial: Option<wgpu::TextureView>,
    pub gui_size: [u32; 2],
    /// Set 1 of the clouds' draw: their offset and palette.
    pub clouds: Option<&'a wgpu::BindGroupLayout>,
    /// The game can hand its rain and snow to the pack.
    pub weather: bool,
    /// The game can hand its first-person hand to the pack.
    pub hand: bool,
}

/// This frame's block outline, when the pack draws it: the outline buffer (one instance per
/// edge, pack_lines.rs) and the edges in it.
pub(super) struct Lines {
    pub edges: wgpu::Buffer,
    pub count: u32,
}

/// This frame's clouds, when the pack draws them: their vertices, uniform, quad indices and
/// quad count.
pub(super) struct Clouds {
    pub vertices: wgpu::Buffer,
    pub group: wgpu::BindGroup,
    pub indices: wgpu::Buffer,
    pub quads: u32,
}

/// This frame's rain and snow, when the pack draws them: their vertices, the quad indices, the
/// quads of each kind (rain, snow), each kind's sprite, and a number that changes with them.
pub(super) struct Weather {
    pub vertices: wgpu::Buffer,
    pub indices: wgpu::Buffer,
    pub quads: [std::ops::Range<u32>; 2],
    pub sprites: [Option<wgpu::TextureView>; 2],
    pub generation: u64,
}

/// Shadow cache: the key of the shadow map the shadow targets hold. Only the
/// shadow passes write those targets, so while the key matches they still hold
/// it and the pass is skipped.
#[derive(Default)]
struct ShadowCache {
    key: Option<ShadowCacheKey>,
}

/// Key for validating the shadow cache.
/// Must match the cache state exactly to be considered valid.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShadowCacheKey {
    sun_angle: f32,
    moon_angle: f32,
    snapped_camera: Option<DVec3>,
    shadow_settings_hash: u64,
    shadow_scene_revision: (u64, u64),
    ticks: u64,
    day_time: i64,
    shadow_uniforms_hash: u64,
    /// The far tiles casting into this frame's shadow map (`gfx.rs`'s
    /// `shadow_lods`, key and fade each): a tile finishing its upload inside
    /// the shadow box changes the map without touching any input above.
    shadow_lods_hash: u64,
}

pub struct PackPost {
    setup_pending: bool,
    pub notes: Vec<String>,
    passes: Vec<Pass>,
    /// Shadow cache for temporal reprojection.
    shadow_cache: ShadowCache,
    /// Immutable eligibility of the finalized shadow programs for temporal reuse.
    shadow_cache_eligible: bool,
    /// Hash of this frame's far-tile shadow casters, set by the renderer
    /// before the frame draws (see `ShadowCacheKey::shadow_lods_hash`).
    shadow_lods_hash: u64,
    /// What draws terrain (`gbuffers_terrain` or its fallback), between `prepare` and `deferred`;
    /// when the pack draws terrain in two parts, solid terrain only (`gbuffers_terrain_solid` or
    /// its fallback).
    terrain: Option<Pass>,
    /// What draws cutout terrain (`gbuffers_terrain_cutout` or its fallback), after `terrain`,
    /// when the pack draws terrain in two parts. A pack with no program for one part has only
    /// the other.
    terrain_cutout: Option<Pass>,
    /// Cached label for the shared solid+cutout render pass when `terrain` and `terrain_cutout`
    /// both exist (`solid` or `solid+cutout`), avoiding a per-frame allocation.
    shared_terrain_label: Option<String>,
    /// Whether terrain with a `Pass::depth_prepass` takes it this frame, by measured GPU time.
    /// `None` on Apple's tiled GPUs: always.
    prepass_tune: Option<super::tune::Tune>,
    /// What draws translucent terrain (`gbuffers_water` or its fallback), after `deferred`.
    water: Option<Pass>,
    /// What draws the sky (`gbuffers_skybasic` or its fallback), before terrain, and its vertices.
    sky: Option<Sky>,
    /// What draws entities and block entities, after terrain, and their vertices.
    entities: Option<Entities>,
    /// What draws the clouds, after entities, and this frame's clouds.
    clouds: Option<Pass>,
    /// What draws the block outline (`gbuffers_line`, else `gbuffers_basic`), and this frame's.
    lines: Option<Pass>,
    line_draw: Option<Lines>,
    cloud_draw: Option<Clouds>,
    /// The pack draws the clouds (`gbuffers_clouds` or its fallback), even with a program that
    /// writes nothing (a pack drawing its own clouds discards vanilla's), or `clouds=off`: the
    /// game's clouds are not drawn.
    hides_clouds: bool,
    /// The pack has a sky (`gbuffers_skybasic`) or sun and moon (`gbuffers_skytextured`)
    /// program: vanilla's stays hidden even when the program writes nothing.
    hides_sky: bool,
    hides_celestial: bool,
    sky_visibility: horizon_shaders::SkyVisibility,
    /// `colortex0ClearColor`, when the pack sets it.
    sky_clear: Option<[f32; 4]>,
    /// What draws rain and snow (the same program, each with its kind's sprite as `texture`),
    /// after translucent terrain, this frame's weather and the sprites' generation bound.
    weather: Option<[Pass; 2]>,
    weather_draw: Option<Weather>,
    weather_generation: u64,
    /// What draws the first-person hand (`gbuffers_hand` or its fallback), after the opaque
    /// world, and its vertices.
    hand: Option<(Pass, super::pack_hand::PackHand)>,
    /// `gbuffers_hand_water` (or its fallback): the hand's translucent quads, after deferred.
    hand_water: Option<Pass>,
    /// Compiled pack programs for mod `RenderPipeline`s declaring a `PackBinding`.
    mod_passes: Vec<mod_bindings::ModPass>,
    colortex0_blendable: bool,
    /// Cached pipeline slots handled by `mod_passes` (zero-alloc query on frame hot path).
    bound_mod_slots: Vec<usize>,
    /// Which auxiliary mod depth targets are actually sampled by some pass in this pack.
    aux_depth_sampled: Vec<bool>,
    /// Per-frame mod uniforms with automatic `previous_name` tracking.
    mod_uniform_store: mod_bindings::ModUniformStore,
    /// Scratch buffer reused when collecting mod pipeline quad runs per pass.
    mod_draw_scratch: Vec<std::ops::Range<u32>>,
    /// Exports `targets.depth` (`depthtex0`) back to Horizon's reversed-Z `world_depth`.
    export_depth: Option<(wgpu::RenderPipeline, wgpu::BindGroupLayout)>,
    export_depth_group: Option<(wgpu::Texture, wgpu::BindGroup)>,
    /// The pre-translucent copy: `depthtex1`, or `depthtex2` without a shader hand.
    depth1: bool,
    /// A program after the hand reads `depthtex2`: it is copied before the hand.
    depth2: bool,
    /// Translucent terrain reads the boats' water patches (`Targets::water_mask`).
    water_mask: bool,
    /// The water patches' depth holds patches (or was never cleared): cleared before the next
    /// frame's are drawn.
    water_mask_dirty: bool,
    /// The shadow buffers, when the shadow pass runs (2.5), and the `shadowcomp` programs.
    shadow_targets: Option<super::pack_shadow::ShadowTargets>,
    /// What draws solid terrain from the light (`shadow`, or `shadow_solid` when split),
    /// cutout terrain (`shadow_cutout`, when split), and translucent terrain (`shadow_water`).
    shadow_terrain: Option<Pass>,
    shadow_terrain_cutout: Option<Pass>,
    /// Cached label for the shared shadow solid+cutout render pass when `shadow_terrain` and
    /// `shadow_terrain_cutout` share one render pass.
    shared_shadow_terrain_label: Option<String>,
    /// `end_portal.png`'s atlas rect this frame, and a texture of its own copied from it that
    /// End portal draws bind as their atlas.
    portal_rect: [f32; 4],
    portal_texture: Option<([f32; 4], wgpu::TextureView)>,
    shadow_water: Option<Pass>,
    shadow_comp: Vec<Pass>,
    /// Buffers with mipmaps (filterable ones a program asks them for).
    mipped: u16,
    /// Buffers whose mip chain matches their first level, this frame.
    mips_valid: u16,
    /// The downsampling pipelines of each format with mipmaps.
    down: HashMap<wgpu::TextureFormat, DownPipelines>,
    /// The per-draw uniforms of gbuffers programs.
    draws: DrawUniforms,
    /// On devices using the attribute stream, resolve model/fluid ids at upload.
    pub(super) attribute_ids: Option<Vec<i32>>,
    /// Set 3 of pulled terrain: an unknown-source fallback and immutable state/sprite tables.
    /// Each page's bind group tracks both its vertex buffer and optional source sidecar.
    block_ids: Option<(wgpu::BindGroupLayout, wgpu::Buffer, wgpu::Buffer)>,
    page_groups: HashMap<u32, (wgpu::Buffer, Option<wgpu::Buffer>, wgpu::BindGroup)>,
    gui_size: [u32; 2],
    /// GPU time of each pass, while the renderer asks for it (`pack_timing.rs`).
    pub timing: Option<super::pack_timing::PassTiming>,
    /// Labels of shaded render passes opened for solid terrain (`TerrainList::Solid*`) in the last draw.
    #[cfg(test)]
    recorded_solid_terrain_passes: Vec<String>,
    /// Labels of render passes opened for solid shadow terrain (`TerrainList::ShadowSolid*`).
    #[cfg(test)]
    recorded_shadow_terrain_passes: Vec<String>,
    /// Buffers copied from B to A at the start of the last frame.
    #[cfg(test)]
    recorded_history_copies: u16,
    /// Actual attachment load ops recorded during `run()` for post passes.
    #[cfg(test)]
    recorded_post_loads: Vec<(String, u32, wgpu::LoadOp<wgpu::Color>)>,
    /// `(pass_name, buffer)` mipmap chains regenerated during `run()`.
    #[cfg(test)]
    recorded_mipmaps: Vec<(String, usize)>,
    /// `depthtex0` at the screen's centre, read back for `centerDepthSmooth`.
    center_depth: Option<super::pack_center_depth::CenterDepth>,
    export_depth_since: Option<std::time::Instant>,
    /// `shaders.properties`' custom uniforms, after the frame's in `uniforms.values`.
    custom: horizon_shaders::Custom,
    atlas: Option<wgpu::TextureView>,
    material_maps: Option<[wgpu::TextureView; 2]>,
    /// The shared atlas's normal and specular paged maps (`set_paged_maps`).
    paged_maps: [Option<wgpu::TextureView>; 2],
    lightmap: wgpu::TextureView,
    deferred_pre: u16,
    composite_pre: u16,
    formats: [wgpu::TextureFormat; BUFFERS],
    clears: [Option<[f32; 4]>; BUFFERS],
    /// Buffers of a three-channel format, and whether their textures are new: then they get
    /// alpha 1 before the next frame.
    rgb: u16,
    rgb_unset: bool,
    used: u16,
    /// Buffers some pass draws into the "alt" side of or flips; the others' B is their A.
    doubled: u16,
    /// `size.buffer.*`.
    sizes: [Option<horizon_shaders::BufferSize>; BUFFERS],
    /// Buffers bound as images, and those also copied for a pass that samples them.
    storage: u16,
    copied: u16,
    /// Uncleared buffers needing B copied back to A when a frame ends on B.
    history_copies: u16,
    /// Bit n set: B is buffer n's "main".
    main: u16,
    targets: Option<Targets>,
    noise: wgpu::TextureView,
    dummy: wgpu::TextureView,
    dummy_black: wgpu::TextureView,
    dummy_normal: wgpu::TextureView,
    dummy_3d: wgpu::TextureView,
    dummy_1d: wgpu::TextureView,
    /// `image.*` and `bufferObject.*`.
    images: Vec<pack_images::PackImage>,
    /// Set 5 of programs with a geometry stage.
    indices: Option<wgpu::BindGroupLayout>,
    /// Cached set-5 index bindings for geometry-stage terrain draws.
    geometry_indices: GeometryIndicesCache,
    shadow_culling: horizon_shaders::ShadowCulling,
    gpu: Gpu,
    /// Zeros to clear images by copying, where the device has no `clear_texture`.
    zeros: Option<wgpu::Buffer>,
    /// What the images no `image.*` gives bind.
    stand_ins: Vec<pack_images::StandIn>,
    dump: Option<pack_images::Dump>,
    buffers: pack_images::Buffers,
    textures: Vec<pack_textures::PackTexture>,
    /// The stand-in shadow map and its comparison sampler; cleared on the first frame.
    shadow: (wgpu::TextureView, wgpu::Sampler),
    shadow_cleared: bool,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    repeat: wgpu::Sampler,
    nearest_repeat: wgpu::Sampler,
    atlas_sampler: wgpu::Sampler,
    /// colortex buffers' (`SamplerKind::Buffer`).
    buffer_sampler: wgpu::Sampler,
    /// None when it would write nothing: colortex0 holds integers and there is no depth to copy
    /// nor buffer to clear.
    blit: Option<(wgpu::RenderPipeline, wgpu::BindGroupLayout)>,
    /// The blit also writes depthtex0 (some program reads it) and clears these buffers.
    blit_depth: bool,
    blit_clears: Vec<usize>,
    /// Buffers cleared in passes of their own (more than the blit's eight attachments).
    other_clears: Vec<usize>,
    /// Source views identify the world target, including replacements at the same size.
    blit_group: Option<([wgpu::TextureView; 2], wgpu::BindGroup)>,
    /// Shows colortex0 when the pack has no `final` (OQ-5).
    copy: (wgpu::RenderPipeline, wgpu::BindGroupLayout),
    /// Copies the picture `final` drew at the world's size onto the window: no flip, it is
    /// already in the screen's rows.
    upscale: (wgpu::RenderPipeline, wgpu::BindGroupLayout),
    /// The same for a picture smaller than the window, as sharp as `sharpness` asks.
    enlarge: (wgpu::RenderPipeline, wgpu::BindGroupLayout),
    /// The Upscaling Sharpness setting, 0..=1 (`set_sharpness`), and its uniform.
    sharpness: f32,
    sharpness_buffer: wgpu::Buffer,
    /// The picture `final` draws while the world's size is not the window's.
    final_target: Option<FinalTarget>,
    /// Frames in a row given up for want of video memory (`targets.rs`).
    given_up: u32,
    /// What a scaled screenshot's frame made without scopes of its own (`targets.rs`): the
    /// images (bit n: image n) and the storage buffers, dropped where its scopes failed.
    unchecked: (u64, bool),
    screen: wgpu::TextureFormat,
    uniforms: FrameUniforms,
}

/// Why a pack can't run, and the notes of loading it until then (why programs were skipped).
#[derive(Debug)]
pub struct Refused {
    pub reason: String,
    pub notes: Vec<String>,
}

impl Refused {
    /// The reason of a build stopped by its `cancel` flag (`PackPost::new`).
    const CANCELLED: &str = "cancelled";
    fn cancelled(notes: Vec<String>) -> Self {
        Self {
            reason: Self::CANCELLED.into(),
            notes,
        }
    }
    /// Whether the build was cancelled (another pack or dimension asked for): not the pack's
    /// fault, so nothing to report to the player.
    pub fn is_cancelled(&self) -> bool {
        self.reason == Self::CANCELLED
    }
    /// The reason of a pack that found no room in video memory for what it makes as it loads:
    /// not the pack's fault either, and the same files may load the next time.
    const NO_ROOM: &str = "video memory is full";
    pub(super) fn no_room() -> Self {
        Self {
            reason: Self::NO_ROOM.into(),
            notes: Vec::new(),
        }
    }
    pub fn is_no_room(&self) -> bool {
        self.reason == Self::NO_ROOM
    }
}

impl PackPost {
    #[cfg(test)]
    fn find_post_pass(&self, name: &str) -> Option<&Pass> {
        self.passes
            .iter()
            .chain(self.shadow_comp.iter())
            .find(|pass| pass.name == name)
    }

    #[cfg(test)]
    pub(super) fn pass_overwrite_state(&self, name: &str) -> Option<(u32, bool)> {
        self.find_post_pass(name)
            .map(|pass| (pass.overwrite_locations, pass.viewport.is_none()))
    }

    #[cfg(test)]
    pub(super) fn can_overwrite_location(&self, name: &str, location: u32) -> Option<bool> {
        self.find_post_pass(name)
            .map(|pass| pass.can_overwrite(location))
    }

    #[cfg(test)]
    pub(super) fn recorded_post_load(
        &self,
        name: &str,
        location: u32,
    ) -> Option<wgpu::LoadOp<wgpu::Color>> {
        self.recorded_post_loads
            .iter()
            .rev()
            .find(|(pass, loc, _)| pass == name && *loc == location)
            .map(|(_, _, load)| *load)
    }

    #[cfg(test)]
    pub(super) fn mipped_mask(&self) -> u16 {
        self.mipped
    }

    #[cfg(test)]
    pub(super) fn recorded_mipmaps(&self) -> &[(String, usize)] {
        &self.recorded_mipmaps
    }

    /// The Upscaling Sharpness setting, 0..=1: how crisp a picture smaller than the window is
    /// enlarged. At 0 it is stretched smoothly.
    pub fn set_sharpness(&mut self, queue: &wgpu::Queue, sharpness: f32) {
        if sharpness != self.sharpness {
            self.sharpness = sharpness;
            queue.write_buffer(&self.sharpness_buffer, 0, bytemuck::bytes_of(&sharpness));
        }
    }

    /// The shared atlas's normal and specular paged maps (`paged_maps.rs`), which the programs
    /// drawing its geometry read as `normals` and `specular`; set before the first frame (a pass's
    /// bind groups are kept once made). A missing one reads as the dummy (flat, no specular).
    pub fn set_paged_maps(&mut self, maps: [Option<wgpu::TextureView>; 2]) {
        self.paged_maps = maps;
    }

    /// The player's Texture Filtering and Max Anisotropy (`Renderer::set_texture_filtering`).
    /// The classic pack atlas keeps nearest texels in every mode (#25565): packs sample
    /// `gtexture` directly, and wgpu's anisotropic sampler requires linear magnification, which
    /// blurs their pixel art. The stitched atlas's padding still follows the anisotropy, which
    /// `Renderer` handles by reloading the pack when the padding moves.
    pub fn set_texture_filtering(
        &mut self,
        _device: &wgpu::Device,
        _filtering: u32,
        _anisotropy: u16,
    ) {
    }

    /// Splits `entities` (`Frame::entities`) between the pack and Horizon by its runs
    /// (`spans`): the pack's part is uploaded for this frame's draw, Horizon's goes to `rest`.
    pub fn prepare_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        entities: &[super::Vertex],
        spans: &[super::pack_draw::EntitySpan],
        crumbling: [f32; 4],
        portal: [f32; 4],
        rest: &mut Vec<super::Vertex>,
        skin: Option<&super::entity_skin::SkinFrame>,
        motion: (&[(u32, u64)], &[u32]),
    ) {
        self.portal_rect = portal;
        let shadow = self.shadow_casters();
        let Some(e) = &mut self.entities else {
            rest.clear();
            rest.extend_from_slice(entities);
            return;
        };
        let drawn = e.passes.each_ref().map(Option::is_some);
        e.geometry.prepare(
            device,
            queue,
            &self.draws.layout,
            entities,
            spans,
            drawn,
            (crumbling, self.gui_size),
            shadow,
            rest,
            skin,
            motion,
        );
    }

    /// Every stage a posable subject can use must have a compiled fallback.
    /// Special models, player and eye/tagged layers retain their CPU paths.
    pub fn skins_entities(&self) -> bool {
        self.entities
            .as_ref()
            .is_some_and(|e| e.passes[..3].iter().all(Option::is_some))
    }

    pub fn skin_target(&self) -> Option<&wgpu::Buffer> {
        self.entities.as_ref().map(|e| e.geometry.skin_target())
    }

    /// Which entity runs the shadow pass draws: none without it.
    pub fn shadow_casters(&self) -> super::pack_entities::Casters {
        let Some(e) = self
            .entities
            .as_ref()
            .filter(|_| self.shadow_targets.is_some())
        else {
            return Default::default();
        };
        super::pack_entities::Casters {
            entities: e.shadow[0].is_some(),
            only_player: e.only.0,
            blocks: e.shadow[1].is_some(),
            only_lit: e.only.1,
        }
    }

    pub(super) fn await_export_center_depth(&mut self) {
        self.export_depth_since = Some(std::time::Instant::now());
    }

    pub(super) fn poll_export_center_depth(
        &mut self,
        device: &wgpu::Device,
    ) -> Result<bool, String> {
        let Some(since) = self.export_depth_since else {
            return Ok(true);
        };
        let depth = self
            .center_depth
            .as_mut()
            .ok_or("the shader pack copied no centre depth")?;
        if depth.poll_completed(device)?.is_some() {
            self.export_depth_since = None;
            Ok(true)
        } else if since.elapsed() >= super::frame_export::FRAME_EXPORT_STALL_TIMEOUT {
            Err("export stalled waiting for the frame's centre depth".into())
        } else {
            Ok(false)
        }
    }

    /// The centre depth the frame copied: its readback, started by calling it right after the
    /// frame's submission.
    pub fn submitted(&mut self) -> Option<impl FnOnce() + Send + 'static + use<>> {
        self.center_depth.as_mut()?.submitted()
    }

    /// Whether the pack draws entities or block entities itself.
    pub fn has_entities(&self) -> bool {
        self.entities.is_some()
    }

    /// Includes split programs and fallbacks chosen when the pack was built.
    pub(super) fn reads_terrain(&self) -> bool {
        self.has_terrain() || self.has_water() || self.has_shadow()
    }

    pub(super) fn with_attribute_ids(mut self, ids: impl FnOnce() -> Vec<i32>) -> Self {
        if self.block_ids.is_none() && self.reads_terrain() {
            self.attribute_ids = Some(ids());
        }
        self
    }

    /// Whether the pack draws solid terrain in the main view.
    pub fn has_terrain(&self) -> bool {
        self.terrain.is_some() || self.split_terrain()
    }

    /// Whether the pack draws solid terrain into the shadow map.
    pub(super) fn has_solid_shadow(&self) -> bool {
        self.shadow_targets.is_some()
            && (self.shadow_terrain.is_some() || self.split_shadow_terrain())
    }

    /// Whether the pack's shadow pass draws terrain.
    pub fn has_shadow(&self) -> bool {
        self.has_solid_shadow() || (self.shadow_targets.is_some() && self.shadow_water.is_some())
    }

    /// Whether the pack draws solid terrain into the shadow map with a program without a
    /// geometry stage, which reads the arena page as the flat list's calls have it: one with a
    /// geometry stage reads the flat list's indices itself, and its draws stay in that list, as
    /// they do where no program draws them (`gfx::pack_shadow_indirect`).
    pub fn shadow_solid_flat(&self) -> bool {
        self.has_solid_shadow()
            && self.shadow_terrain.as_ref().is_none_or(|p| p.geometry == 0)
            && self
                .shadow_terrain_cutout
                .as_ref()
                .is_none_or(|p| p.geometry == 0)
    }

    /// Whether the pack draws the sky (disc, sunset, stars, void) itself.
    /// What the world's background is when the pack draws the sky: colortex0's clear colour
    /// (`None`: the fog colour, its default).
    pub fn sky_clear(&self) -> Option<[f32; 4]> {
        self.sky_clear.filter(|_| self.has_sky())
    }

    /// Whether the pack has a sky program, drawing or not: vanilla's sky is then not drawn.
    pub fn has_sky(&self) -> bool {
        self.hides_sky
    }

    /// Whether the pack has the sun and moon's program, drawing or not.
    pub fn has_celestial(&self) -> bool {
        self.hides_celestial
    }

    /// Whether the pack draws translucent terrain itself.
    pub fn has_water(&self) -> bool {
        self.water.is_some()
    }

    /// The names of the programs that run, in order.
    pub fn programs(&self) -> Vec<&str> {
        self.passes.iter().map(|p| p.name.as_str()).collect()
    }

    /// Whether a running pass can read resource-pack companion maps. Resolve this after
    /// pipeline fallback and texture overrides, independently of whether maps exist yet.
    pub fn needs_material_maps(&self) -> bool {
        let sky = self
            .sky
            .iter()
            .flat_map(|s| s.basic.iter().chain(&s.textured));
        let entities = self
            .entities
            .iter()
            .flat_map(|e| e.passes.iter().chain(&e.shadow).flatten());
        self.passes
            .iter()
            .chain(sky)
            .chain(
                [
                    &self.terrain,
                    &self.terrain_cutout,
                    &self.water,
                    &self.clouds,
                    &self.lines,
                    &self.hand_water,
                    &self.shadow_terrain,
                    &self.shadow_terrain_cutout,
                    &self.shadow_water,
                ]
                .into_iter()
                .flatten(),
            )
            .chain(entities)
            .chain(self.weather.iter().flatten())
            .chain(self.hand.iter().map(|h| &h.0))
            .chain(&self.shadow_comp)
            // A pass's compute stages bind textures of their own.
            .flat_map(|pass| std::iter::once(pass).chain(&pass.compute))
            .any(|pass| {
                (pass.material_maps || pass.paged)
                    && pass
                        .samplers
                        .iter()
                        .any(|s| matches!(s.source, Source::Normals | Source::Specular))
            })
    }

    /// Drops every pass's cached bind groups, compute stages included: they name views that
    /// were made again.
    fn forget_groups(&mut self) {
        let sky = self
            .sky
            .iter_mut()
            .flat_map(|s| s.basic.iter_mut().chain(&mut s.textured));
        let entities = self
            .entities
            .iter_mut()
            .flat_map(|e| e.passes.iter_mut().chain(&mut e.shadow).flatten());
        let passes = self
            .passes
            .iter_mut()
            .chain(&mut self.terrain)
            .chain(&mut self.terrain_cutout)
            .chain(&mut self.water)
            .chain(sky)
            .chain(entities)
            .chain(&mut self.clouds)
            .chain(&mut self.lines)
            .chain(self.weather.iter_mut().flatten())
            .chain(self.hand.iter_mut().map(|h| &mut h.0))
            .chain(&mut self.hand_water)
            .chain(&mut self.shadow_terrain)
            .chain(&mut self.shadow_terrain_cutout)
            .chain(&mut self.shadow_water)
            .chain(&mut self.shadow_comp)
            .chain(self.mod_passes.iter_mut().map(|m| &mut m.pass));
        for pass in passes {
            pass.groups.clear();
            pass.portal_groups.clear();
            for c in &mut pass.compute {
                c.groups.clear();
                c.portal_groups.clear();
            }
        }
    }

    /// Whether a picture smaller than the window is enlarged at the Upscaling Sharpness: only
    /// `final`'s is, a pack without one has colortex0 copied.
    pub(super) fn enlarges(&self) -> bool {
        self.passes.iter().any(|p| p.group == Group::Final)
    }

    /// Fixed pack requirements, independent of this frame's entities and cache key.
    pub(super) fn can_cache_shadows(&self) -> bool {
        self.shadow_cache_eligible && self.images.is_empty() && self.shadow_targets.is_some()
    }
}

#[cfg(test)]
mod snorm_tests;

#[cfg(test)]
#[path = "pack_post/depth_test.rs"]
mod depth_test;

#[cfg(test)]
#[path = "pack_post/terrain_parts_tests.rs"]
mod terrain_parts_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod destination_tests;

#[cfg(test)]
#[path = "pack_material_tests.rs"]
mod material_tests;

#[cfg(test)]
mod material_demand_tests;

#[cfg(test)]
#[path = "pack_paged_maps_tests.rs"]
mod paged_maps_tests;

#[cfg(test)]
mod rgb_alpha_tests;

#[cfg(test)]
mod packed_tests;

#[cfg(test)]
mod trinary_tests;

#[cfg(test)]
mod const_offset_tests;

#[cfg(test)]
mod integer_colortex0_tests;

#[cfg(test)]
mod atlas_mip_tests;

#[cfg(test)]
mod atlas_filter_tests;

#[cfg(test)]
mod wrong_type_uniform_tests;

#[cfg(test)]
mod atlas_name_post_tests;

#[cfg(test)]
mod unknown_sampler_terrain_tests;

#[cfg(test)]
mod mipmap_box_tests;

#[cfg(test)]
mod colortex_mip_blend_tests;

#[cfg(test)]
#[path = "pack_sky_visibility_tests.rs"]
mod sky_visibility_tests;

#[cfg(test)]
mod material_route_tests;

#[cfg(test)]
mod no_room_tests;

#[cfg(test)]
mod atlas_size_tests;

#[cfg(test)]
mod overwrite_load_tests;

#[cfg(test)]
mod depth_prepass_tests;

#[cfg(test)]
mod fast_mipmap_tests;

#[cfg(test)]
mod shadow_parts_tests;

/// The cached group 5 binding for a geometry-stage terrain pass.
#[derive(Default)]
pub(super) struct GeometryIndicesCache {
    group: Option<((wgpu::Buffer, wgpu::BindGroupLayout), wgpu::BindGroup)>,
}

/// An arena page's key, native vertices and optional per-quad source records.
pub(super) type TerrainPage = (u32, wgpu::Buffer, Option<wgpu::Buffer>);

/// A pipeline, made once: `Pipeline`'s, filled by its `Job`.
type Slot<T> = std::sync::Arc<std::sync::OnceLock<T>>;
