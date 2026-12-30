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
mod sky;

pub use mod_bindings::{ModFrame, WorldBoundary};

mod flip_carry;
mod targets;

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
    /// with `Statement::Kill` on Apple tiled GPUs. Both slots must be filled before use; if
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

/// The wgpu format of a pack format (6.7), the nearest one wgpu can render to.
fn texture_format(f: Format, features: wgpu::Features) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as T;
    let pick = |r, rg, rgba| match f.channels {
        1 => r,
        2 => rg,
        _ => rgba,
    };
    let half = pick(T::R16Float, T::Rg16Float, T::Rgba16Float);
    match (f.kind, f.bits) {
        (Kind::Unorm, 10) => T::Rgb10a2Unorm,
        (Kind::Unorm, 16)
            if features.contains(
                wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
                    | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
            ) =>
        {
            pick(T::R16Unorm, T::Rg16Unorm, T::Rgba16Unorm)
        }
        (Kind::Unorm, b) if b <= 8 => pick(T::R8Unorm, T::Rg8Unorm, T::Rgba8Unorm),
        (Kind::Float, 32) => pick(T::R32Float, T::Rg32Float, T::Rgba32Float),
        (Kind::Float, 11) if features.contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE) => {
            T::Rg11b10Ufloat
        }
        (Kind::Int, 8) => pick(T::R8Sint, T::Rg8Sint, T::Rgba8Sint),
        (Kind::Int, 16) => pick(T::R16Sint, T::Rg16Sint, T::Rgba16Sint),
        (Kind::Int, _) => pick(T::R32Sint, T::Rg32Sint, T::Rgba32Sint),
        (Kind::Uint, 8) => pick(T::R8Uint, T::Rg8Uint, T::Rgba8Uint),
        (Kind::Uint, 10) => T::Rgb10a2Uint,
        (Kind::Uint, 16) => pick(T::R16Uint, T::Rg16Uint, T::Rgba16Uint),
        (Kind::Uint, _) => pick(T::R32Uint, T::Rg32Uint, T::Rgba32Uint),
        // Snorm, 16-bit norm without the feature, RGB9_E5: half floats hold them.
        _ => half,
    }
}

/// `format` where `renders` says it can be a colour target, else the nearest float format that can:
/// the same channels at 16 bits, then `Rgba8Unorm`. On OpenGL the 32-bit and 16-bit float formats
/// render only with `GL_EXT_color_buffer_float`/`half_float`, and wgpu aborts on creating a target
/// without. Other formats pass through. Float colour buffers are only sampled (never blended), so
/// RENDER_ATTACHMENT is the only usage that decides.
fn renderable_float(
    format: wgpu::TextureFormat,
    renders: impl Fn(wgpu::TextureFormat) -> bool,
) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as T;
    let half = match format {
        T::R32Float | T::R16Float => T::R16Float,
        T::Rg32Float | T::Rg16Float => T::Rg16Float,
        T::Rgba32Float | T::Rgba16Float => T::Rgba16Float,
        _ => return format,
    };
    if renders(format) {
        format
    } else if renders(half) {
        half
    } else {
        T::Rgba8Unorm
    }
}

/// [`texture_format`] made renderable on this adapter (see [`renderable_float`]).
fn target_format(
    f: Format,
    features: wgpu::Features,
    adapter: &wgpu::Adapter,
) -> wgpu::TextureFormat {
    renderable_float(texture_format(f, features), |format| {
        (adapter.get_texture_format_features(format).allowed_usages)
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
    })
}

/// The SNORM wgpu format of SNORM pack format `f`, where this adapter can render to it. Iris
/// stores such a buffer clamped to [-1, 1] and quantised to its bits; elsewhere the half floats of
/// [`texture_format`] stand in.
fn snorm_format(
    f: Format,
    features: wgpu::Features,
    adapter: &wgpu::Adapter,
) -> Option<wgpu::TextureFormat> {
    use wgpu::TextureFormat as T;
    let format = match (f.kind, f.bits, f.channels) {
        (Kind::Snorm, 8, 1) => T::R8Snorm,
        (Kind::Snorm, 8, 2) => T::Rg8Snorm,
        (Kind::Snorm, 8, _) => T::Rgba8Snorm,
        (Kind::Snorm, 16, 1) => T::R16Snorm,
        (Kind::Snorm, 16, 2) => T::Rg16Snorm,
        (Kind::Snorm, 16, _) => T::Rgba16Snorm,
        _ => return None,
    };
    let mut needs = wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    if f.bits == 16 {
        needs |= wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
    }
    let renders = (adapter.get_texture_format_features(format).allowed_usages)
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT);
    (features.contains(needs) && renders).then_some(format)
}

/// The texture behind sampler `name` in a program of the shadow buffers (`shadow_space`: buffer
/// n is shadowcolor n) or of the others, when the shadow pass runs (`shadow_pass`). `shadow` is
/// `shadowtex1` when the program also declares `watershadow` (6.3).
/// Whether a `ty` sampler can read a custom texture of `sample_type`: custom textures hold
/// colours, never depth to compare against.
fn fits(ty: &str, sample_type: wgpu::TextureSampleType) -> bool {
    use wgpu::TextureSampleType as T;
    !ty.contains("Shadow")
        && match sample_type {
            T::Sint => ty.starts_with('i'),
            T::Uint => ty.starts_with('u'),
            _ => ty.starts_with('s'),
        }
}

/// `hz_depth_linear` for a program: 1 for each of shadowtex0, shadowtex1, `shadow` and
/// `watershadow` whose depth filters (`linear`, bit n: shadowtex n). `shadow` is shadowtex1 in a
/// program that also declares `watershadow` (6.3).
fn depth_linear(interface: &horizon_shaders::Interface, linear: u8) -> [f32; 4] {
    let watershadow = interface.samplers.iter().any(|s| s.name == "watershadow");
    [0, 1, usize::from(watershadow), 0].map(|n| f32::from(linear >> n & 1))
}

fn source(name: &str, shadow_space: bool, shadow_pass: bool, watershadow: bool) -> Source {
    let shadow_color = horizon_shaders::shadow_color(name);
    let shadow_depth = match name {
        "shadowtex0" | "watershadow" | "shadowtex0HW" => Some(0),
        "shadowtex1" | "shadowtex1HW" => Some(1),
        "shadow" => Some(usize::from(watershadow)),
        _ => None,
    };
    if shadow_pass {
        if let Some(n) = shadow_depth {
            return Source::ShadowDepth(n, name.ends_with("HW"));
        }
        if let Some(n) = shadow_color {
            return if shadow_space {
                Source::Color(n)
            } else {
                Source::ShadowColor(n)
            };
        }
    }
    if shadow_space && horizon_shaders::buffer_index(name).is_some() {
        // colortex buffers are not this pass's.
        return Source::Dummy;
    }
    match name {
        "depthtex0" | "gdepthtex" => Source::Depth,
        "depthtex1" => Source::Depth1,
        "depthtex2" => Source::Depth2,
        "noisetex" => Source::Noise,
        "texture" | "gtexture" | "tex" => Source::Atlas,
        "lightmap" => Source::Lightmap,
        "normals" => Source::Normals,
        "specular" => Source::Specular,
        horizon_shaders::WATER_MASK => Source::WaterMask,
        n => horizon_shaders::buffer_index(n).map_or(Source::Dummy, Source::Color),
    }
}

/// `size`×`size` RGB white noise (6.4), from a fixed seed so every run looks the same.
fn noise(device: &wgpu::Device, queue: &wgpu::Queue, size: u32) -> wgpu::TextureView {
    let size = size.min(device.limits().max_texture_dimension_2d);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let texels: Vec<u8> = (0..size as usize * size as usize * 4)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if i % 4 == 3 { 255 } else { (state >> 56) as u8 }
        })
        .collect();
    texture(device, queue, "Shader pack noisetex", size, &texels)
}

fn texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    side: u32,
    texels: &[u8],
) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        tex.as_image_copy(),
        texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(side * 4),
            rows_per_image: None,
        },
        size,
    );
    tex.create_view(&Default::default())
}

fn sampler(
    device: &wgpu::Device,
    filter: wgpu::FilterMode,
    address: wgpu::AddressMode,
) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Shader pack"),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: filter,
        min_filter: filter,
        ..Default::default()
    })
}

/// The block atlas's sampler: nearest texels, blended between the two nearest levels, as our
/// probe packs read `gtexture` (#9307). Classic packs sample `gtexture` directly; vanilla's
/// crisp look with a linear/anisotropic sampler comes from `sampleNearest` in its terrain
/// shaders, which classic packs don't use. wgpu also requires linear min/mag/mip filters for
/// anisotropy, which would blur their magnified pixel art, so the pack atlas keeps nearest
/// texels in every Texture Filtering mode (#25565).
fn atlas_sampler_descriptor() -> wgpu::SamplerDescriptor<'static> {
    wgpu::SamplerDescriptor {
        label: Some("Shader pack atlas"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: 1,
        ..Default::default()
    }
}

/// Builds both even (hardware bilinear) and odd (exact weighted box) downsampling pipelines
/// for `format`, sharing one bind group layout and `pack_post.wgsl` shader module.
fn down_pipelines(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> DownPipelines {
    let float = wgpu::TextureSampleType::Float { filterable: true };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fs_down"),
        entries: &[
            texture_entry(0, float),
            entry(
                2,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fs_down"),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let make = |entry_point: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry_point),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                targets: &[target(format)],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    DownPipelines {
        even: make("fs_down_even"),
        odd: make("fs_down"),
        layout,
    }
}

/// Bitmask of `colortex` buffers in `samplers` whose texture binding appears in `mip_bindings`.
/// Callers only invoke this for non-shadow passes (shadow-space passes never bind colortex mip
/// chains).
fn color_mip_reads(
    samplers: &[Binding],
    mip_bindings: &std::collections::BTreeSet<(u32, u32)>,
) -> u16 {
    samplers.iter().fold(0u16, |mask, s| match s.source {
        Source::Color(b) if mip_bindings.contains(&(0, s.binding)) => mask | (1u16 << b),
        _ => mask,
    })
}

/// Whether `PackPost::sizes_differ` can skip `pass` at some render size.
fn pass_can_skip_for_size(
    pass: &Pass,
    sizes: &[Option<horizon_shaders::BufferSize>; BUFFERS],
) -> bool {
    if pass.group.shadow() || pass.group == Group::Final {
        return false;
    }
    let mut it = pass.writes.iter().map(|&(_, b)| sizes[b]);
    let Some(first) = it.next() else {
        return false;
    };
    it.any(|s| s != first)
}

/// Which of the uncleared, double-buffered targets need their frame-start copy (#30480).
///
/// `preserve` excludes in-place/compute accesses, images, pre-flips and flips without a write.
/// For the rest, require *every* write to replace the entire alternate and flip to it. Then
/// the first write replaces B before any read of A. A stays inaccessible until another full
/// write replaces A and flips back to it, even if that write never comes. This holds anew on
/// every frame. A read in the very first writer (including mip generation) still sees old A.
fn history_copies(
    passes: &[Pass],
    sizes: &[Option<horizon_shaders::BufferSize>; BUFFERS],
    history: u16,
    mut preserve: u16,
) -> u16 {
    let mut replaced = 0;
    for pass in passes {
        if history & !preserve == 0 {
            break;
        }
        preserve |= (pass.reads | pass.mipmaps) & !replaced;
        if pass.written & history & !preserve == 0 {
            continue;
        }
        // Setup runs once, geometry can be culled and mixed-size draws can disappear on resize.
        if !matches!(
            pass.group,
            Group::Begin | Group::Prepare | Group::Deferred | Group::Composite
        ) || pass.geometry != 0
            || pass_can_skip_for_size(pass, sizes)
        {
            preserve |= pass.written;
            continue;
        }
        for &(location, b) in &pass.writes {
            let bit = 1 << b;
            // Use the effective flip, including forced flips carried from dropped passes,
            // and the same vertex, fragment, blend, write-mask and viewport proof as LoadOp.
            if pass.flip & bit != 0 && pass.can_overwrite(location) {
                replaced |= bit;
            } else {
                preserve |= bit;
            }
        }
    }
    history & (preserve | !replaced)
}

/// Clears `pass.mipmaps` bits that no reachable pass can observe beyond mip level 0 before an
/// unconditional write clears `mips_valid` or the frame ends (`self.mips_valid = 0`).
///
/// Buffers subject to any flip without a write (`unwritten_flips`: `deferred_pre`, `composite_pre`,
/// or `pass.flip & !pass.written`, including flips carried from dropped passes) can switch `main`
/// back to an earlier physical side while `mips_valid` stays set; whenever any pass reads such a
/// buffer beyond level 0, all of its mipmap requests are retained conservatively.
fn prune_dead_mipmaps(
    passes: &mut [Pass],
    opaque_mip_reads: u16,
    translucent_mip_reads: u16,
    unwritten_flips: u16,
    sizes: &[Option<horizon_shaders::BufferSize>; BUFFERS],
) {
    struct PassInfo {
        group: Group,
        is_render: bool,
        can_skip_size: bool,
        written: u16,
        self_mip_reads: u16,
        compute_mip_reads: u16,
    }
    let info: Vec<PassInfo> = passes
        .iter()
        .map(|p| PassInfo {
            group: p.group,
            is_render: matches!(p.pipeline, Pipeline::Render(_)),
            can_skip_size: pass_can_skip_for_size(p, sizes),
            written: p.written,
            self_mip_reads: p.mip_reads,
            compute_mip_reads: p.compute.iter().fold(0u16, |m, c| m | c.mip_reads),
        })
        .collect();
    let any_mip_read = info
        .iter()
        .fold(opaque_mip_reads | translucent_mip_reads, |m, p| {
            m | p.self_mip_reads | p.compute_mip_reads
        });

    for (i, pass) in passes.iter_mut().enumerate() {
        if pass.mipmaps == 0 {
            continue;
        }
        if !info[i].is_render {
            // Compute-only passes return before `self.mipmap` runs in `PackPost::run`.
            pass.mipmaps = 0;
            continue;
        }
        let mut live_mask = 0u16;
        for b in 0..BUFFERS {
            let bit = 1u16 << b;
            if pass.mipmaps & bit == 0 {
                continue;
            }
            if any_mip_read & bit == 0 {
                continue;
            }
            if unwritten_flips & bit != 0 {
                live_mask |= bit;
                continue;
            }
            // `pass.compute` ran before `pass`'s mipmaps, so start with `pass`'s own draw.
            if info[i].self_mip_reads & bit != 0 {
                live_mask |= bit;
                continue;
            }
            // Whenever `pass` actually executes `self.mipmap`, there is no early return before
            // `self.mips_valid &= !pass.written` right after its draw, so writing `b` here clears
            // bit `b` before any subsequent pass or gbuffer phase can observe it.
            if info[i].written & bit != 0 {
                continue;
            }
            let mut checked_opaque =
                !matches!(info[i].group, Group::Setup | Group::Begin | Group::Prepare);
            let mut checked_translucent = !matches!(
                info[i].group,
                Group::Setup | Group::Begin | Group::Prepare | Group::Deferred
            );
            let mut live = false;
            let mut killed = false;
            for next in &info[i + 1..] {
                if !checked_opaque
                    && !matches!(next.group, Group::Setup | Group::Begin | Group::Prepare)
                {
                    checked_opaque = true;
                    if opaque_mip_reads & bit != 0 {
                        live = true;
                        break;
                    }
                }
                if !checked_translucent && matches!(next.group, Group::Composite | Group::Final) {
                    checked_translucent = true;
                    if translucent_mip_reads & bit != 0 {
                        live = true;
                        break;
                    }
                }
                if (next.compute_mip_reads | next.self_mip_reads) & bit != 0 {
                    live = true;
                    break;
                }
                if next.group != Group::Setup
                    && next.is_render
                    && !next.can_skip_size
                    && next.written & bit != 0
                {
                    killed = true;
                    break;
                }
            }
            if !live && !killed {
                if !checked_opaque && opaque_mip_reads & bit != 0 {
                    live = true;
                }
                if !checked_translucent && translucent_mip_reads & bit != 0 {
                    live = true;
                }
            }
            if live {
                live_mask |= bit;
            }
        }
        pass.mipmaps = live_mask;
    }
}

/// A full-screen helper pipeline of ours (`pack_post.wgsl`).
fn helper(
    device: &wgpu::Device,
    vertex: &str,
    entry: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
    targets: &[Option<wgpu::ColorTargetState>],
    depth: Option<wgpu::DepthStencilState>,
) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Shader pack helpers"),
        source: wgpu::ShaderSource::Wgsl(include_str!("pack_post.wgsl").into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(entry),
        entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets,
        }),
        multiview_mask: None,
        cache: None,
    });
    (pipeline, layout)
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT | wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    texture_entry_of(binding, sample_type, wgpu::TextureViewDimension::D2)
}

fn texture_entry_of(
    binding: u32,
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    entry(
        binding,
        wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        },
    )
}

/// `blend.<program>`'s factors as wgpu's, adding both terms.
fn blend_state(b: horizon_shaders::Blend) -> wgpu::BlendState {
    use horizon_shaders::Factor as F;
    use wgpu::BlendFactor as W;
    let f = |f| match f {
        F::Zero => W::Zero,
        F::One => W::One,
        F::SrcColor => W::Src,
        F::OneMinusSrcColor => W::OneMinusSrc,
        F::DstColor => W::Dst,
        F::OneMinusDstColor => W::OneMinusDst,
        F::SrcAlpha => W::SrcAlpha,
        F::OneMinusSrcAlpha => W::OneMinusSrcAlpha,
        F::DstAlpha => W::DstAlpha,
        F::OneMinusDstAlpha => W::OneMinusDstAlpha,
        F::SrcAlphaSaturate => W::SrcAlphaSaturated,
    };
    let component = |src, dst| wgpu::BlendComponent {
        src_factor: f(src),
        dst_factor: f(dst),
        operation: wgpu::BlendOperation::Add,
    };
    wgpu::BlendState {
        color: component(b[0], b[1]),
        alpha: component(b[2], b[3]),
    }
}

/// A buffer whose texels are floats (normalized or not), not integers.
fn holds_floats(format: wgpu::TextureFormat) -> bool {
    matches!(
        format.sample_type(None, None),
        Some(wgpu::TextureSampleType::Float { .. })
    )
}

fn target(format: wgpu::TextureFormat) -> Option<wgpu::ColorTargetState> {
    Some(wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })
}

/// Color-attachment cost includes component alignment, not only the copied texel size.
fn attachment_bytes(bytes: u32, format: wgpu::TextureFormat) -> u32 {
    let alignment = format
        .target_component_alignment()
        .expect("color attachment");
    bytes.next_multiple_of(alignment) + format.target_pixel_byte_cost().expect("color attachment")
}

/// The viewport of `scale.<program>` (scale, offset x, offset y) on buffers of `size`, in whole
/// pixels, at least one and inside them. Buffer rows are GL's, so the offsets count from GL's
/// bottom-left corner as they are.
fn viewport(size: [u32; 2], [scale, x, y]: [f32; 3]) -> [f32; 4] {
    let [w, h] = size.map(|n| n as f32);
    let (x, y) = ((x * w).floor().min(w - 1.0), (y * h).floor().min(h - 1.0));
    [
        x,
        y,
        (scale * w).floor().clamp(1.0, w - x),
        (scale * h).floor().clamp(1.0, h - y),
    ]
}

fn attach(
    view: &wgpu::TextureView,
    ops: wgpu::Operations<wgpu::Color>,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops,
    })
}

/// Which of the frame's terrain draws: the camera's solid or translucent ones, or the shadow
/// camera's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerrainList {
    /// All of the camera's solid draws, for a pack that draws solid terrain in one pass.
    Solid,
    /// The camera's solid draws that hold quads over opaque texels (`mesher::Part::Opaque`),
    /// for a pack that draws solid and cutout terrain with programs of their own
    /// (`PackPost::split_terrain`); quads of the other part among them are left out by the
    /// program (`pack_atlas::game_terrain`).
    SolidOpaque,
    /// The camera's solid draws that hold cutout quads (`mesher::Part::Cutout`), for the same.
    SolidCutout,
    Translucent,
    /// All of the shadow camera's solid draws, for a pack drawing shadow terrain in one pass.
    ShadowSolid,
    /// The shadow camera's opaque solid draws (`PackPost::split_shadow_terrain`).
    ShadowSolidOpaque,
    /// The shadow camera's cutout solid draws (`PackPost::split_shadow_terrain`).
    ShadowSolidCutout,
    ShadowTranslucent,
}

impl TerrainList {
    fn translucent(self) -> bool {
        matches!(self, Self::Translucent | Self::ShadowTranslucent)
    }

    /// Whether the list draws the camera's solid terrain, whole or one of its parts.
    #[cfg(test)]
    pub(super) fn solid(self) -> bool {
        matches!(self, Self::Solid | Self::SolidOpaque | Self::SolidCutout)
    }

    /// Whether the list draws the shadow camera's solid terrain, whole or one of its parts.
    #[cfg(test)]
    pub(super) fn shadow_solid(self) -> bool {
        matches!(
            self,
            Self::ShadowSolid | Self::ShadowSolidOpaque | Self::ShadowSolidCutout
        )
    }
}

/// Whether `solid` and `cutout` can draw inside one render pass, keeping colour and depth
/// attachments on-chip between them (critical on Apple's tiled GPUs).
fn can_share_terrain_pass(solid: &Pass, cutout: &Pass) -> bool {
    let written_read = if solid.group.shadow() {
        (cutout.reads | cutout.shadow_reads) & solid.written != 0
    } else {
        cutout.reads & solid.written != 0
    };
    solid.group == cutout.group
        && solid.writes == cutout.writes
        && !solid.sink
        && !cutout.sink
        && solid.viewport == cutout.viewport
        && cutout.compute.is_empty()
        && cutout.snapshots == 0
        && cutout.mipmaps == 0
        && cutout.copies == 0
        && cutout.image_copies == 0
        && shadow_copies(cutout) == 0
        && !written_read
        && solid.images.is_empty()
        && cutout.images.is_empty()
        && !solid.buffers
        && !cutout.buffers
        && solid.depth_prepass_pipelines().is_some() == cutout.depth_prepass_pipelines().is_some()
}

/// The cached group 5 binding for a geometry-stage terrain pass.
#[derive(Default)]
pub(super) struct GeometryIndicesCache {
    group: Option<((wgpu::Buffer, wgpu::BindGroupLayout), wgpu::BindGroup)>,
}

impl GeometryIndicesCache {
    pub(super) fn get_or_create<'a>(
        &'a mut self,
        device: &wgpu::Device,
        buffer: &wgpu::Buffer,
        layout: &wgpu::BindGroupLayout,
    ) -> &'a wgpu::BindGroup {
        let matches = self
            .group
            .as_ref()
            .is_some_and(|((old_buffer, old_layout), _)| {
                old_buffer == buffer && old_layout == layout
            });
        if !matches {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack geometry indices"),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.group = Some(((buffer.clone(), layout.clone()), group));
        }
        &self.group.as_ref().unwrap().1
    }
}

/// Draws the game's terrain of one list into a pass; calls its third argument with each arena
/// page before drawing from it.
/// Draws a list's terrain: indexed, or for a program with a geometry stage, without indices and
/// with that many instances (and its index buffer bound in set 5 by this layout).
pub(super) type TerrainDraw<'a> = dyn FnMut(
        &mut wgpu::RenderPass<'_>,
        TerrainList,
        &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
        Option<(u32, &wgpu::BindGroupLayout)>,
        &mut GeometryIndicesCache,
    ) + 'a;

/// An arena page's key, native vertices and optional per-quad source records.
pub(super) type TerrainPage = (u32, wgpu::Buffer, Option<wgpu::Buffer>);

/// Header (sprite-rect words, state count), sprite rectangles, then model/fluid ids.
/// Keeping immutable tables together leaves the existing three storage bindings intact.
pub(super) fn terrain_tables(table: &[i32], rects: &[u32]) -> Vec<i32> {
    let rects = if rects.is_empty() { &[0, 0][..] } else { rects };
    [rects.len() as i32, (table.len() / 2) as i32]
        .into_iter()
        .chain(rects.iter().map(|&v| v as i32))
        .chain(table.iter().copied())
        .collect()
}

pub(super) fn block_ids(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    table: &[i32],
    rects: &[u32],
) -> Option<(wgpu::BindGroupLayout, wgpu::Buffer, wgpu::Buffer)> {
    let buffer = |label, contents: &[u8]| {
        if contents.len() as u64 > device.limits().max_storage_buffer_binding_size {
            return None;
        }
        let buffer = super::arena::try_create(
            device,
            label,
            contents.len() as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        )?;
        queue.write_buffer(&buffer, 0, contents);
        Some(buffer)
    };
    let ids = buffer("Unknown terrain sources", &[0; 8])?;
    let rects = buffer(
        "Shader pack terrain tables",
        bytemuck::cast_slice(&terrain_tables(table, rects)),
    )?;
    let storage = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Shader pack terrain"),
        entries: &[storage(0), storage(1), storage(2)],
    });
    Some((layout, ids, rects))
}

/// The game's geometry a gbuffers program draws: its vertex buffers and, for flat draws
/// (flat.rs), the layout of their bind group 1.
#[derive(Clone)]
pub(super) struct Geometry<'a> {
    pub buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    pub table: Option<&'a wgpu::BindGroupLayout>,
    /// Writes depth (the sky does not).
    pub depth_write: bool,
    /// What `texture` reads instead of the block atlas.
    pub atlas: Option<wgpu::TextureView>,
    /// This draw uses the block atlas's surface identities.
    pub material_maps: bool,
    /// `mc_Entity`'s table at set 3 (flat terrain).
    pub ids: Option<&'a wgpu::BindGroupLayout>,
    /// Back faces are culled, as for the game's own terrain.
    pub cull: bool,
}

/// What a pack brings besides its programs: custom textures, images and storage buffers.
struct Resources<'a> {
    textures: &'a [pack_textures::PackTexture],
    images: &'a [pack_images::PackImage],
    /// The images this device can't make.
    left_out: &'a [horizon_shaders::CustomImage],
    buffers: &'a pack_images::Buffers,
    /// Set 5 of a program with a geometry stage: the draw's indices.
    indices: Option<&'a wgpu::BindGroupLayout>,
    gpu: Gpu,
    /// The buffers whose format can be bound as an image.
    storable: u16,
    /// Shadow buffers whose actual format supports storage binding on this device.
    shadow_storable: u16,
    /// Available `shadowcolor` buffers (`0b11` normally, `0b1111_1111` with `HIGHER_SHADOWCOLOR`).
    shadow_colors: u16,
    /// Buffer formats this adapter can't blend though every device may (`Rgba8Snorm` on
    /// llvmpipe): their outputs draw unblended rather than fail the program.
    unblendable: Vec<wgpu::TextureFormat>,
    /// The buffers of a three-channel format (`rgb`): they have no alpha to write, and read 1.
    rgb: u16,
    /// The bits per channel a buffer of a small packed format keeps ([`packed::bits`]).
    packed: [Option<[u8; 4]>; BUFFERS],
    /// The stage (`texture.<stage>`) of the programs built so far, and the buffers one of them
    /// flipped: a `texture.<stage>.colortexN` no longer stands in for buffer N in the stage's
    /// later programs, which read what was written, as in Iris. `final` continues
    /// `composite`'s. (Super Duper Vanilla's `texture.composite.colortex0` is its clouds, read
    /// before `composite4` writes bloom there; Bliss's `colortex6` is blue noise until
    /// `composite5` writes it.)
    released: std::cell::Cell<(&'static str, u16)>,
    /// The formats and dimensions of the images no `image.*` gives, for their stand-ins.
    stand_ins: &'a std::cell::RefCell<Vec<(wgpu::TextureFormat, wgpu::TextureViewDimension)>>,
    /// Bit n: shadowtex n read through a plain sampler filters linearly (`shadowtexNNearest`
    /// unset): the translator's helpers blend a gather of it (`hz_depth_linear`).
    shadow_linear: u8,
    /// While the pack is laid out for `compile`: the pipelines its programs need. `None`
    /// compiles each as its program is built.
    jobs: Option<std::cell::RefCell<Vec<Job>>>,
    /// Mod-declared auxiliary depth sampler names mapped to their aux depth target index.
    mod_depth_samplers: &'a [(String, usize)],
    /// Mod-declared per-frame uniform store for resolving uniform slots during pass construction.
    mod_uniforms: &'a mod_bindings::ModUniformStore,
}

impl Resources<'_> {
    /// The slot of the render pipeline `job` makes: filled now, or by `compile` when the pack
    /// is laid out.
    fn render_pipeline(&self, device: &wgpu::Device, job: RenderJob) -> Slot<wgpu::RenderPipeline> {
        let slot = Slot::default();
        let job = Job::Render(slot.clone(), job);
        match &self.jobs {
            Some(jobs) => jobs.borrow_mut().push(job),
            None => job.create(device),
        }
        slot
    }
    /// As `render_pipeline`, for an optional optimization pipeline whose refusal leaves the
    /// slot empty rather than failing the program or pack.
    fn optional_render_pipeline(
        &self,
        device: &wgpu::Device,
        job: RenderJob,
    ) -> Slot<wgpu::RenderPipeline> {
        let slot = Slot::default();
        let job = Job::OptionalRender(slot.clone(), job);
        match &self.jobs {
            Some(jobs) => jobs.borrow_mut().push(job),
            None => {
                if let Err(e) = job.create_checked(device) {
                    log::debug!(
                        "shader pack: optional pipeline {} skipped ({e})",
                        job.label()
                    );
                }
            }
        }
        slot
    }
    /// As `render_pipeline`, for a compute pipeline.
    fn compute_pipeline(
        &self,
        device: &wgpu::Device,
        job: ComputeJob,
    ) -> Slot<wgpu::ComputePipeline> {
        let slot = Slot::default();
        let job = Job::Compute(slot.clone(), job);
        match &self.jobs {
            Some(jobs) => jobs.borrow_mut().push(job),
            None => job.create(device),
        }
        slot
    }
}

/// Fixed-state overrides or additional pipelines [`build_pass`] makes for this draw.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtraPipeline {
    None,
    /// Each registration supplies its own state even if two slots link the same GLSL.
    Mod {
        through_walls: bool,
        bias: Option<wgpu::DepthBiasState>,
    },
    /// `Pass::water_mask`.
    WaterMask,
    /// `Pass::no_depth_write`.
    NoDepthWrite,
    /// `Pass::no_depth_write`, blending as `RenderPipelines.BANNER_PATTERN` does where the
    /// program has no `blend.*` of its own (`PostProgram::vanilla_translucent_parts`).
    TranslucentPart,
    /// Optional `Pass::depth_prepass` pair for opaque terrain programs on Apple tiled GPUs.
    TerrainDepthPrepass,
}

/// A pipeline, made once: `Pipeline`'s, filled by its `Job`.
type Slot<T> = std::sync::Arc<std::sync::OnceLock<T>>;

/// What a render pipeline of a pack's program is made of, kept to make it later.
#[derive(Clone)]
struct RenderJob {
    label: String,
    layout: wgpu::PipelineLayout,
    vs: wgpu::ShaderModule,
    fs: wgpu::ShaderModule,
    /// The vertex buffers: stride, step mode and attributes.
    buffers: Vec<Option<(u64, wgpu::VertexStepMode, Vec<wgpu::VertexAttribute>)>>,
    primitive: wgpu::PrimitiveState,
    depth_stencil: Option<wgpu::DepthStencilState>,
    targets: Vec<Option<wgpu::ColorTargetState>>,
}

/// What a compute pipeline of a pack's program is made of.
struct ComputeJob {
    label: String,
    layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
}

/// A pipeline to make, and the slot it goes in.
enum Job {
    Render(Slot<wgpu::RenderPipeline>, RenderJob),
    OptionalRender(Slot<wgpu::RenderPipeline>, RenderJob),
    Compute(Slot<wgpu::ComputePipeline>, ComputeJob),
}

/// A compiled pipeline paired with its slot, stored only after `checked` succeeds.
enum BuiltPipeline {
    Render(Slot<wgpu::RenderPipeline>, wgpu::RenderPipeline),
    Compute(Slot<wgpu::ComputePipeline>, wgpu::ComputePipeline),
}

impl BuiltPipeline {
    fn store(self) {
        match self {
            BuiltPipeline::Render(slot, pipeline) => {
                let _ = slot.set(pipeline);
            }
            BuiltPipeline::Compute(slot, pipeline) => {
                let _ = slot.set(pipeline);
            }
        }
    }
}

impl Job {
    /// Makes the pipeline (the driver compiles its shaders here) into its slot.
    fn create(&self, device: &wgpu::Device) {
        self.build(device).store();
    }
    /// Makes the pipeline under error scopes and fills its slot only on success.
    fn create_checked(&self, device: &wgpu::Device) -> Result<(), String> {
        let memory = self
            .is_optional()
            .then(|| device.push_error_scope(wgpu::ErrorFilter::OutOfMemory));
        let built = checked(device, || self.build(device));
        match memory.and_then(|s| pollster::block_on(s.pop())) {
            Some(e) => Err(format!("out of memory: {e}")),
            None => built.map(BuiltPipeline::store),
        }
    }
    fn build(&self, device: &wgpu::Device) -> BuiltPipeline {
        match self {
            Job::Render(slot, j) | Job::OptionalRender(slot, j) => {
                let buffers: Vec<Option<wgpu::VertexBufferLayout>> = j
                    .buffers
                    .iter()
                    .map(|b| {
                        b.as_ref()
                            .map(|(stride, step, attributes)| wgpu::VertexBufferLayout {
                                array_stride: *stride,
                                step_mode: *step,
                                attributes,
                            })
                    })
                    .collect();
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&j.label),
                    layout: Some(&j.layout),
                    vertex: wgpu::VertexState {
                        module: &j.vs,
                        entry_point: Some("main"),
                        compilation_options: Default::default(),
                        buffers: &buffers,
                    },
                    primitive: j.primitive,
                    depth_stencil: j.depth_stencil.clone(),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &j.fs,
                        entry_point: Some("main"),
                        compilation_options: Default::default(),
                        targets: &j.targets,
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                BuiltPipeline::Render(slot.clone(), pipeline)
            }
            Job::Compute(slot, j) => {
                let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(&j.label),
                    layout: Some(&j.layout),
                    module: &j.module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                });
                BuiltPipeline::Compute(slot.clone(), pipeline)
            }
        }
    }
    fn label(&self) -> &str {
        match self {
            Job::Render(_, j) | Job::OptionalRender(_, j) => &j.label,
            Job::Compute(_, j) => &j.label,
        }
    }
    fn is_optional(&self) -> bool {
        matches!(self, Job::OptionalRender(..))
    }
}

/// Makes the pipelines of `jobs` on as many threads as the machine has cores (up to 8): the
/// driver compiles a big pack's programs for tens of seconds one at a time, on one core. The
/// first one wgpu or the driver refuses, with why; `None` when all are made.
///
/// A refusal doesn't stop the others: every job is made, so that the serial rebuild `new` then
/// runs finds the driver's shader cache warm instead of compiling the rest cold, one at a time.
/// `cancel` set stops handing out jobs: the caller then drops the pack (`PackPost::new`).
fn compile(
    device: &wgpu::Device,
    jobs: &[Job],
    cancel: &std::sync::atomic::AtomicBool,
) -> Option<(String, String)> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let threads = horizon_threads::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 8)
        .min(jobs.len().max(1));
    let next = AtomicUsize::new(0);
    let refused = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while !cancel.load(Ordering::Relaxed)
                    && let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if let Err(e) = job.create_checked(device) {
                        if job.is_optional() {
                            log::debug!(
                                "shader pack: optional pipeline {} skipped ({e})",
                                job.label()
                            );
                        } else {
                            let mut refused = refused.lock().unwrap_or_else(|e| e.into_inner());
                            refused.get_or_insert((job.label().to_owned(), e));
                        }
                    }
                }
            });
        }
    });
    refused.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Vertex buffer layouts owned, for a `RenderJob`.
fn owned_buffers(
    buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
) -> Vec<Option<(u64, wgpu::VertexStepMode, Vec<wgpu::VertexAttribute>)>> {
    buffers
        .iter()
        .map(|b| {
            b.as_ref()
                .map(|b| (b.array_stride, b.step_mode, b.attributes.to_vec()))
        })
        .collect()
}

/// A program's bind group layout (its uniform block, samplers and images) and how each sampler
/// and image binds. `None` (with a note) for an image the game can't give it.
fn bindings(
    features: wgpu::Features,
    interface: &horizon_shaders::Interface,
    name: &str,
    group: Group,
    buffers: &[u32],
    geometry: Option<&Geometry<'_>>,
    formats: &[wgpu::TextureFormat; BUFFERS],
    shadow: Option<&[wgpu::TextureFormat; SHADOW_COLORS]>,
    notes: &mut Vec<String>,
    pack: &Resources<'_>,
) -> Option<(
    Vec<wgpu::BindGroupLayoutEntry>,
    Vec<Binding>,
    HashMap<u32, u32>,
    u16,
    u16,
    Vec<(u32, Image)>,
)> {
    let textures = pack.textures;
    if let Some(b) = interface.buffers.iter().find(|&&b| !pack.buffers.has(b)) {
        notes.push(format!("{name}: buffer {b} has no `bufferObject.{b}`"));
        return None;
    }
    let mut entries = vec![entry(
        0,
        wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )];
    let mut samplers = Vec::new();
    let (mut kinds, mut slots) = (HashMap::new(), HashMap::new());
    let mut reads = 0u16;
    let mut shadow_reads = 0u16;
    let watershadow = interface.samplers.iter().any(|s| s.name == "watershadow");
    // Opaque gbuffers draws cannot sample their own attachments. Translucent draws can
    // read colortex4 and above from the preceding deferred stage; those reads use a copy
    // taken before the draw, so the sampled texture is never also an attachment. For shadow
    // geometry, derive the attached mask from actual fragment outputs mapped through `buffers`
    // so depth-only shadow passes (whose default `buffers` is `[0, 1]` with zero colour outputs)
    // can sample `shadowcolor` written by an earlier shadow pass instead of reading a blank stand-in.
    let in_place = match geometry {
        Some(_) if group.shadow() => interface
            .outputs
            .iter()
            .filter_map(|&location| buffers.get(location as usize))
            .fold(0u16, |m, &b| m | 1 << b),
        Some(_) => buffers.iter().fold(0u16, |m, &b| m | 1 << b),
        None => 0,
    };
    for s in &interface.samplers {
        let float = wgpu::TextureSampleType::Float { filterable: true };
        // A stand-in of the sampler's own dimension.
        let stand_in = if s.ty.contains("1D") {
            wgpu::TextureViewDimension::D1
        } else if s.ty.contains("3D") {
            wgpu::TextureViewDimension::D3
        } else {
            wgpu::TextureViewDimension::D2
        };
        if let Some(def) = pack
            .left_out
            .iter()
            .find(|d| d.sampler.as_deref() == Some(s.name.as_str()))
        {
            notes.push(format!(
                "{name}: samples image `{}`, which is left out",
                def.name
            ));
            return None;
        }
        let released = pack.released.get();
        let custom = pack_textures::find(textures, group, &s.ty, &s.name).filter(|&i| {
            let t = &textures[i];
            // A PNG under `texture.<stage>.<name>` whose name is no sampler of the game's
            // isn't bound: the sampler reads as if it had no texture. Iris 1.11.7 with a probe
            // pack of ours (#9064) bound it over `gaux2` and `noisetex` but not over names of its
            // own, where a raw texture was bound; this rule is a fit to those cases.
            let unbound = t.png
                && t.stage != horizon_shaders::EVERY_STAGE
                && source(&s.name, false, true, false) == Source::Dummy;
            !unbound
                && (t.stage != pack_textures::stage(group)
                    || released.0 != t.stage
                    || horizon_shaders::buffer_index(&t.name)
                        .is_none_or(|b| released.1 & 1 << b == 0))
        });
        let image = pack
            .images
            .iter()
            .position(|i| i.def.sampler.as_deref() == Some(s.name.as_str()));
        let (src, sample_type, dimension) = match custom {
            _ if let Some(k) = image => {
                let i = &pack.images[k];
                (Source::Image(k), i.sample_type(features), i.dimension)
            }
            Some(i) if !fits(&s.ty, textures[i].sample_type) => {
                notes.push(format!(
                    "{name}: `{} {}` can't read texture.{}.{}",
                    s.ty, s.name, textures[i].stage, textures[i].name
                ));
                (Source::Dummy, float, stand_in)
            }
            Some(i) => {
                let t = &textures[i];
                let src = match t.image {
                    pack_textures::Image::Lightmap => Source::Lightmap,
                    pack_textures::Image::Atlas => Source::Atlas,
                    pack_textures::Image::AtlasNormals => Source::Normals,
                    pack_textures::Image::AtlasSpecular => Source::Specular,
                    pack_textures::Image::View(_) => Source::Custom {
                        index: i,
                        blur: t.blur,
                        clamp: t.clamp,
                    },
                };
                (src, t.sample_type, t.dimension)
            }
            None => {
                let mut src = pack
                    .mod_depth_samplers
                    .iter()
                    .find(|(name, _)| *name == s.name)
                    .map(|&(_, idx)| Source::ModDepth(idx))
                    .unwrap_or_else(|| {
                        source(&s.name, group.shadow(), shadow.is_some(), watershadow)
                    });
                // A sampler the game gives no texture reads texture unit 0, as do the atlas's
                // names: the atlas in gbuffers programs, `colortex0` in deferred, composite and
                // final (OptiFine's shaders.txt). Iris 1.11.7 read the atlas through a name of
                // ours in gbuffers_terrain, and the scene in `colortex0` through such a name and
                // through `gtexture`, `tex` and `texture` in those three, with or without
                // `colortex0` declared (probe packs of ours, #9307). Translucent programs and
                // the other groups weren't measured and keep the stand-in.
                let unit_0 = match group {
                    Group::Gbuffers => Some(Source::Atlas),
                    Group::Deferred | Group::Composite | Group::Final => Some(Source::Color(0)),
                    _ => None,
                };
                // A name of the game's that has no texture here (a shadow sampler with no
                // shadow pass) stays blank; so does a sampler that isn't 2D, and one under a
                // `texture.<stage>.<name>` left unbound (#9064's probe read a 16-texel-wide
                // texture there in final, undiagnosed).
                let unknown = src == Source::Dummy
                    && source(&s.name, false, true, false) == Source::Dummy
                    && s.ty == "sampler2D"
                    && !textures.iter().any(|t| t.name == s.name);
                // colortex0 to colortex3 (gcolor, gdepth, gnormal, composite) are no gbuffers
                // samplers in shaders.txt's table: Iris 1.11.7 read the atlas through each of
                // colortex0-3 and gnormal in gbuffers_terrain (our probe, #9307).
                let not_gbuffers =
                    group == Group::Gbuffers && matches!(src, Source::Color(n) if n < 4);
                if let Some(unit_0) = unit_0
                    && (src == Source::Atlas || unknown || not_gbuffers)
                {
                    src = unit_0;
                }
                let unavailable_shadow = match src {
                    Source::Color(n) if group.shadow() => pack.shadow_colors & 1 << n == 0,
                    Source::ShadowColor(n) => pack.shadow_colors & 1 << n == 0,
                    _ => false,
                };
                if unavailable_shadow {
                    if matches!(s.ty.as_str(), "isampler2D" | "usampler2D") {
                        notes.push(format!(
                            "{}: `{} {}` needs HIGHER_SHADOWCOLOR; skipped",
                            name, s.ty, s.name
                        ));
                        return None;
                    }
                    src = Source::Dummy;
                }
                let blank = match src {
                    // The shadow pass writes the shadow map.
                    Source::ShadowDepth(..) => group == Group::Shadow,
                    Source::Atlas => geometry.is_none(),
                    Source::Depth => geometry.is_some(),
                    // Translucent terrain reads the copy; opaque terrain would read itself.
                    Source::Depth1 | Source::Depth2 => group == Group::Gbuffers,
                    Source::Color(n) => {
                        (group != Group::Translucent || n < 4) && in_place & 1 << n != 0
                    }
                    _ => false,
                };
                let mut sample_type = match src {
                    Source::Color(n) => formats[n]
                        .sample_type(None, Some(features))
                        .unwrap_or(float),
                    Source::ShadowColor(n) => shadow
                        .and_then(|f| f[n].sample_type(None, Some(features)))
                        .unwrap_or(float),
                    Source::Depth
                    | Source::Depth1
                    | Source::Depth2
                    | Source::ShadowDepth(..)
                    | Source::WaterMask
                    | Source::ModDepth(_) => wgpu::TextureSampleType::Float { filterable: false },
                    // Unfilterable on WebGPU-level devices; the lightmap is sampled at texel centres.
                    Source::Lightmap => float,
                    _ => float,
                };
                let int = !matches!(sample_type, wgpu::TextureSampleType::Float { .. });
                if s.ty == "sampler2DShadow" {
                    src = match src {
                        Source::ShadowDepth(n, _) => Source::ShadowDepth(n, true),
                        _ => Source::Shadow,
                    };
                    sample_type = wgpu::TextureSampleType::Depth;
                }
                let wanted = match s.ty.as_str() {
                    "sampler2DShadow" => true,
                    "sampler2D" => !int,
                    "isampler2D" => sample_type == wgpu::TextureSampleType::Sint,
                    "usampler2D" => sample_type == wgpu::TextureSampleType::Uint,
                    _ => false,
                };
                if !wanted {
                    notes.push(format!(
                        "{}: `{} {}` is not provided yet",
                        name, s.ty, s.name
                    ));
                    (src, sample_type) = (Source::Dummy, float);
                }
                if blank && sample_type == wgpu::TextureSampleType::Depth {
                    src = Source::Shadow;
                } else if blank {
                    // The blank texture is float: an integer sampler then fails the pipeline (a note).
                    src = Source::Dummy;
                    if int {
                        sample_type = float;
                    }
                }
                let dimension = match src {
                    Source::Dummy => stand_in,
                    _ => wgpu::TextureViewDimension::D2,
                };
                (src, sample_type, dimension)
            }
        };
        let filtering = sample_type == float;
        match src {
            Source::Color(n) => reads |= 1 << n,
            Source::ShadowColor(n) => shadow_reads |= 1 << n,
            _ => {}
        }
        entries.push(texture_entry_of(s.binding, sample_type, dimension));
        let kind = SamplerKind::of(src, filtering);
        let sampler = *kinds.entry(kind).or_insert_with(|| {
            entries.push(entry(
                s.binding + 1,
                wgpu::BindingType::Sampler(kind.binding_type()),
            ));
            s.binding + 1
        });
        slots.insert(s.binding + 1, sampler);
        samplers.push(Binding {
            source: src,
            binding: s.binding,
            filtering,
            sampler,
            dimension,
            atlas_map: custom.is_some() && matches!(src, Source::Normals | Source::Specular),
        });
    }
    let mut images = Vec::new();
    for i in &interface.images {
        let buffer = i
            .name
            .strip_prefix("colorimg")
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n < BUFFERS && !group.shadow());
        let shadow_buffer = shadow_image(i.before.as_deref().unwrap_or(&i.name));
        let own = pack.images.iter().position(|c| c.def.name == i.name);
        let Some(format) = image_format(&i.format) else {
            notes.push(format!("{name}: `{}` has format {}", i.name, i.format));
            return None;
        };
        let dimension = if i.ty.ends_with("1D") {
            wgpu::TextureViewDimension::D1
        } else if i.ty.ends_with("3D") {
            wgpu::TextureViewDimension::D3
        } else {
            wgpu::TextureViewDimension::D2
        };
        // An image no `image.*` gives reads zero, also after the program stored into it
        // (Iris 1.11.7, observed with a probe pack).
        let stand_in = |of: &str, notes: &mut Vec<String>| {
            notes.push(format!(
                "{name}: image `{of}` has no `image.{of}`; it reads zero"
            ));
            let mut stand_ins = pack.stand_ins.borrow_mut();
            if !stand_ins.contains(&(format, dimension)) {
                stand_ins.push((format, dimension));
            }
            (Image::StandIn(format, dimension), format)
        };
        let (target, actual) = if let Some(b) = shadow_buffer {
            let Some(formats) = shadow else {
                notes.push(format!(
                    "{name}: `{}` needs enabled shadow buffers; skipped",
                    i.name
                ));
                return None;
            };
            if dimension != wgpu::TextureViewDimension::D2 || pack.shadow_storable & 1 << b == 0 {
                notes.push(format!(
                    "{name}: `{}` can't be a shadow image on this GPU; skipped",
                    i.name
                ));
                return None;
            }
            (
                if i.before.is_some() {
                    Image::ShadowBefore(b)
                } else {
                    Image::Shadow(b)
                },
                formats[b],
            )
        } else {
            match (buffer, own) {
                (_, Some(k)) => (Image::Custom(k), pack.images[k].format),
                (Some(b), None) => (Image::Color(b), formats[b]),
                (None, None) if i.before.is_some() => {
                    // Bound as the image it copies.
                    let of = i.before.as_deref().unwrap_or_default();
                    let buffer = of
                        .strip_prefix("colorimg")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|&n| n < BUFFERS && !group.shadow());
                    match (buffer, pack.images.iter().position(|c| c.def.name == of)) {
                        (_, Some(k)) => (Image::CustomBefore(k), pack.images[k].format),
                        (Some(b), None) => (Image::ColorBefore(b), formats[b]),
                        (None, None) => stand_in(of, notes),
                    }
                }
                (None, None) => stand_in(&i.name, notes),
            }
        };
        // The texture's format wins over a qualifier `binds_as` takes for it; the module's image
        // then declares it too (`storage_formats_of`).
        if !binds_as(format, actual) {
            notes.push(format!(
                "{name}: `{}` is {} but its texture is {actual:?}",
                i.name, i.format
            ));
            return None;
        }
        let format = actual;
        let access = match i.access.as_str() {
            "writeonly" => wgpu::StorageTextureAccess::WriteOnly,
            "readonly" => wgpu::StorageTextureAccess::ReadOnly,
            "atomic" => wgpu::StorageTextureAccess::Atomic,
            _ => wgpu::StorageTextureAccess::ReadWrite,
        };
        if let Image::Color(b) | Image::ColorBefore(b) = target
            && pack.storable & 1 << b == 0
        {
            notes.push(format!(
                "{name}: `{}` can't be an image on this GPU; skipped",
                i.name
            ));
            return None;
        }
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: i.binding,
            visibility: pack.gpu.storage_stages(),
            ty: wgpu::BindingType::StorageTexture {
                access,
                format,
                view_dimension: dimension,
            },
            count: None,
        });
        images.push((i.binding, target));
    }
    Some((entries, samplers, slots, reads, shadow_reads, images))
}

/// The value slot of the pack's custom uniform `name` for a program declaring it as GLSL type
/// `ty`: after the frame's uniforms, in the order of `custom` (each with the type
/// `shaders.properties` gives it). A `float`, `int`, `vec2`, `vec3` or `vec4` custom uniform
/// declared as another of these types gets none, and reads 0: Iris 1.11.7 logs "Wrong uniform
/// type ... Disabling that uniform" and our probes read 0 there (float as int, int as float,
/// vec3 as vec2, vec2 as vec3; the vec4 cases were not probed). Other pairs (a `bool` on either
/// side) keep the conversion `Value::write` makes: our probe read a float of 2.5 declared
/// `bool` as true in both games.
fn custom_index(custom: &[(String, String)], name: &str, ty: &str) -> Option<usize> {
    const STRICT: [&str; 5] = ["float", "int", "vec2", "vec3", "vec4"];
    let k = custom.iter().position(|(c, _)| c == name)?;
    let declared = custom[k].1.as_str();
    let disabled = declared != ty && STRICT.contains(&declared) && STRICT.contains(&ty);
    (!disabled).then_some(pack_uniforms::NAMES.len() + k)
}

/// The pass of program `p`: a quad, or `geometry` drawn by the game. `None` (with a note) when
/// wgpu refuses it or it writes nothing. `formats` are its buffers' (for a program of the shadow
/// buffers, buffer n is shadowcolor n); `shadow` the shadowcolor formats when the shadow pass
/// runs.
fn build_pass(
    device: &wgpu::Device,
    p: horizon_shaders::PostProgram,
    formats: &[wgpu::TextureFormat; BUFFERS],
    shadow: Option<&[wgpu::TextureFormat; SHADOW_COLORS]>,
    screen: wgpu::TextureFormat,
    notes: &mut Vec<String>,
    geometry: Option<&Geometry<'_>>,
    custom: &[(String, String)],
    draws: &wgpu::BindGroupLayout,
    pack: &Resources<'_>,
    extra: ExtraPipeline,
) -> Option<Pass> {
    let features = device.features();
    // The frame's uniforms, then the pack's custom ones.
    let index = |name: &str, ty: &str| {
        pack_uniforms::index_in(name, geometry.is_some()).or_else(|| custom_index(custom, name, ty))
    };
    let mask = |flips: &[(u32, bool)]| flips.iter().filter(|f| f.1).fold(0u16, |m, f| m | 1 << f.0);
    let mut p = p;
    let program = p.program.take()?;
    let interface = &program.interface;
    let draw = interface.draw;
    let storage = !interface.images.is_empty() || !interface.buffers.is_empty();
    if storage && !pack.gpu.fragment_storage {
        notes.push(format!(
            "{}: this GPU can't write images from a fragment shader; skipped",
            p.name
        ));
        return None;
    }
    // Terrain's geometry stage reads the draw's indices at set 5; entities' walk their quads.
    let reads_indices = p.geometry_triangles > 0
        && (program.vertex.global_variables.iter())
            .any(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == 5));
    if p.geometry_triangles > 0
        && ((reads_indices && pack.indices.is_none()) || !pack.gpu.vertex_storage)
    {
        notes.push(format!(
            "{}: this GPU can't run a geometry stage; skipped",
            p.name
        ));
        return None;
    }
    let (entries, samplers, slots, reads, shadow_reads, images) = bindings(
        features, interface, &p.name, p.group, &p.buffers, geometry, formats, shadow, notes, pack,
    )?;
    let final_pass = p.group == Group::Final;
    // Outputs into an integer buffer, and its integer kind (`packed::bitcast_outputs`).
    let mut int_outputs = Vec::new();
    let mut targets = Vec::new();
    let mut writes = Vec::new();
    let mut written_mask = 0u16;
    // Outputs into a buffer of a small packed format, and the bits it keeps.
    let mut packed_outputs = Vec::new();
    // Each output's own `blend.<program>.<buffer>`, and whether its buffer blends at all: what
    // the sky's part pipelines keep (`PostProgram::vanilla_sky_blends`).
    let mut own_blends: Vec<(Option<wgpu::BlendState>, bool)> = Vec::new();
    for &location in &interface.outputs {
        let l = location as usize;
        if targets.len() <= l {
            targets.resize(l + 1, None);
        }
        if final_pass {
            if location == 0 {
                targets[0] = target(screen);
            }
        } else if let Some(&buffer) = p.buffers.get(l) {
            if written_mask & 1 << buffer != 0 {
                let kind = if p.group.shadow() {
                    "shadowcolor"
                } else {
                    "colortex"
                };
                notes.push(format!(
                    "{}: writes {kind}{buffer} to more than one output; skipped",
                    p.name
                ));
                return None;
            }
            written_mask |= 1 << buffer;
            let format = formats[buffer as usize];
            match format.sample_type(None, Some(features)) {
                Some(wgpu::TextureSampleType::Uint) => {
                    int_outputs.push((location, naga::ScalarKind::Uint));
                }
                Some(wgpu::TextureSampleType::Sint) => {
                    int_outputs.push((location, naga::ScalarKind::Sint));
                }
                _ => {}
            }
            let mut state = target(format);
            if !p.group.shadow()
                && pack.rgb & 1 << buffer != 0
                && let Some(t) = &mut state
            {
                t.write_mask = wgpu::ColorWrites::COLOR;
            }
            let own = p.buffer_blends.iter().find(|(n, _)| *n == buffer);
            let blendable = format
                .guaranteed_format_features(features)
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
                && !pack.unblendable.contains(&format);
            let wants = own.map_or(p.blend, |(_, b)| *b).is_some()
                || (extra == ExtraPipeline::TranslucentPart && p.vanilla_translucent_parts);
            if wants && pack.unblendable.contains(&format) {
                let name = if p.group.shadow() {
                    "shadowcolor"
                } else {
                    "colortex"
                };
                let note =
                    format!("{name}{buffer} ({format:?}) can't blend on this GPU; drawn unblended");
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
            if let (Some(t), Some(b)) = (&mut state, own.map_or(p.blend, |(_, b)| *b))
                && blendable
            {
                t.blend = Some(blend_state(b));
            }
            if own_blends.len() <= l {
                own_blends.resize(l + 1, (None, false));
            }
            let own = own.and_then(|(_, b)| *b).filter(|_| blendable);
            own_blends[l] = (own.map(blend_state), blendable);
            if !p.group.shadow()
                && let Some(bits) = pack.packed[buffer as usize]
            {
                packed_outputs.push((location, bits));
            }
            targets[l] = state;
            writes.push((location, buffer as usize));
        }
    }
    // Outputs past the last buffer the program writes go nowhere, as in GL; a pass has no
    // attachment for them.
    while targets.last().is_some_and(Option::is_none) {
        targets.pop();
    }
    // A program that only writes images draws into a sink that keeps nothing; one drawing
    // geometry has the depth buffer, and draws with no colour target at all. A shadow geometry
    // program that writes only depth (hardware depth or `gl_FragDepth`) also needs no colour
    // attachment.
    let sink = !final_pass && writes.is_empty() && !program.interface.images.is_empty();
    let depth_only_shadow =
        p.group.shadow() && geometry.is_some_and(|g| g.depth_write) && writes.is_empty();
    if sink && geometry.is_none() {
        targets = vec![Some(wgpu::ColorTargetState {
            format: SINK,
            blend: None,
            write_mask: wgpu::ColorWrites::empty(),
        })];
    } else if !final_pass && writes.is_empty() && !sink && !depth_only_shadow {
        notes.push(format!("{}: writes no buffer; skipped", p.name));
        return None;
    }
    let written = writes.iter().fold(0u16, |m, w| m | 1 << w.1);
    if p.group.shadow() && geometry.is_some() && written & shadow_images(&images) != 0 {
        notes.push(format!(
            "{}: a shadow image aliases a render attachment; skipped",
            p.name
        ));
        return None;
    }
    let kept = p
        .flips
        .iter()
        .filter(|f| !f.1)
        .fold(0u16, |m, f| m | 1 << f.0);
    // Gbuffers programs write in place (6.1.6). A forced flip of a buffer the program writes
    // cancels the write's own flip, as in Iris 1.11.7 (probed with packs of our own).
    let flip = if final_pass || geometry.is_some() {
        0
    } else {
        (written & !kept) ^ mask(&p.flips)
    };
    let overwrite_locations = if geometry.is_none() && !final_pass && !sink {
        let proven = horizon_shaders::post_overwrite_locations(&program.vertex, &program.fragment);
        writes
            .iter()
            .filter(|&&(location, buffer)| {
                location < 32
                    && proven.contains(&location)
                    && targets
                        .get(location as usize)
                        .and_then(|t| t.as_ref())
                        .is_some_and(|t| {
                            t.blend.is_none()
                                && (t.write_mask == wgpu::ColorWrites::ALL
                                    || (!p.group.shadow()
                                        && pack.rgb & 1 << buffer != 0
                                        && holds_floats(t.format)
                                        && t.write_mask == wgpu::ColorWrites::COLOR))
                        })
            })
            .fold(0u32, |mask, &(location, _)| mask | (1u32 << location))
    } else {
        0
    };
    let mip_reads = if p.group.shadow() {
        0
    } else {
        let mut mip_bindings = horizon_shaders::module_mip_read_bindings(&program.vertex);
        mip_bindings.extend(horizon_shaders::module_mip_read_bindings(&program.fragment));
        color_mip_reads(&samplers, &mip_bindings)
    };
    let make_module = |mut m: naga::Module, label: &str| {
        share_samplers(&mut m, &slots);
        storage_formats_of(&mut m, &entries);
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(m)),
        })
    };
    let mut fragment = program.fragment;
    packed::quantise_outputs(&mut fragment, &packed_outputs);
    packed::bitcast_outputs(&mut fragment, &int_outputs);
    let prepass_shaders = (extra == ExtraPipeline::TerrainDepthPrepass
        && geometry.is_some_and(|g| g.depth_write)
        && p.geometry_triangles == 0
        && !p.group.shadow()
        && !sink
        && images.is_empty()
        && interface.buffers.is_empty()
        && targets.iter().flatten().all(|t| t.blend.is_none()))
    .then(|| horizon_shaders::build_depth_prepass(&program.vertex, &fragment))
    .flatten()
    .filter(|built| built.stats.worth_prepass());
    let (through_walls, bias) = match extra {
        ExtraPipeline::Mod {
            through_walls,
            bias,
        } => (through_walls, bias),
        _ => (false, None),
    };
    // Damage and block text both pull toward the camera in the pack's GL depth.
    let offset = DepthConvention::Pack.bias((-1.0, -10));
    let created = checked(device, || {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&p.name),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&p.name),
            bind_group_layouts: &[
                Some(&layout),
                geometry.and_then(|g| g.table),
                draw.then_some(draws),
                geometry.and_then(|g| g.ids),
                (!interface.buffers.is_empty()).then_some(&pack.buffers.layout),
                pack.indices.filter(|_| reads_indices),
            ],
            ..Default::default()
        });
        let (vs, fs) = (
            make_module(program.vertex, &p.name),
            make_module(fragment, &p.name),
        );
        let job = RenderJob {
            label: p.name.clone(),
            layout: pipeline_layout,
            vs,
            fs,
            // A geometry stage reads its vertices itself.
            buffers: geometry
                .filter(|_| p.geometry_triangles == 0)
                .map_or_else(Vec::new, |g| owned_buffers(g.buffers)),
            // Rows flipped to GL's turn front faces clockwise.
            primitive: wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Cw,
                cull_mode: geometry
                    .filter(|g| g.cull && p.geometry_triangles == 0)
                    .map(|_| wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: geometry.map(|g| wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(g.depth_write),
                depth_compare: Some(if through_walls {
                    wgpu::CompareFunction::Always
                } else {
                    wgpu::CompareFunction::LessEqual
                }),
                stencil: Default::default(),
                bias: bias
                    .or_else(|| (p.name == "gbuffers_damagedblock").then_some(offset))
                    .unwrap_or_default(),
            }),
            targets: targets.to_vec(),
        };
        // The program's own blend replaced by vanilla's for the part; a buffer's own
        // `blend.<program>.<buffer>` still applies (Iris 1.11.7 blended the sky disc into that
        // buffer only, with a probe pack of ours). Two more pipelines of the program, made
        // with the others (`compile`).
        let sky_parts = p.vanilla_sky_blends.then(|| {
            [None, Some(blend_state(horizon_shaders::STARS_BLEND))].map(|part| {
                let targets: Vec<_> = (job.targets.iter().enumerate())
                    .map(|(l, t)| {
                        let (own, blendable) = own_blends.get(l).copied().unwrap_or((None, false));
                        t.clone().map(|t| wgpu::ColorTargetState {
                            blend: own.or(part.filter(|_| blendable)),
                            ..t
                        })
                    })
                    .collect();
                pack.render_pipeline(
                    device,
                    RenderJob {
                        targets,
                        ..job.clone()
                    },
                )
            })
        });
        // The water patches' pipeline: the same program, depth only.
        let water_mask = (extra == ExtraPipeline::WaterMask).then(|| {
            let targets = (job.targets.iter())
                .map(|t| {
                    t.clone().map(|t| wgpu::ColorTargetState {
                        write_mask: wgpu::ColorWrites::empty(),
                        ..t
                    })
                })
                .collect();
            pack.render_pipeline(
                device,
                RenderJob {
                    targets,
                    ..job.clone()
                },
            )
        });
        // The beam glow's pipeline: the same program, without depth writes. Banner patterns'
        // too (`RenderPipelines.BANNER_PATTERN`), blending translucently where the program has
        // no `blend.*` of its own, a buffer's own `blend.<program>.<buffer>` kept; with one, Iris
        // overrides only the blend.
        let translucent = extra == ExtraPipeline::TranslucentPart && p.vanilla_translucent_parts;
        let no_depth_write = matches!(
            extra,
            ExtraPipeline::NoDepthWrite | ExtraPipeline::TranslucentPart
        )
        .then(|| {
            let blend = blend_state(horizon_shaders::TRANSLUCENT_BLEND);
            let targets = (job.targets.iter().enumerate())
                .map(|(l, t)| {
                    let (own, blendable) = own_blends.get(l).copied().unwrap_or((None, false));
                    t.clone().map(|t| wgpu::ColorTargetState {
                        blend: if translucent {
                            own.or(blendable.then_some(blend))
                        } else {
                            t.blend
                        },
                        ..t
                    })
                })
                .collect();
            pack.render_pipeline(
                device,
                RenderJob {
                    targets,
                    depth_stencil: job.depth_stencil.clone().map(|d| wgpu::DepthStencilState {
                        depth_write_enabled: Some(false),
                        ..d
                    }),
                    ..job.clone()
                },
            )
        });
        // `gbuffers_block` writes GL depth, so the offset is negative. Keep every
        // attachment, blend and discard of the original program.
        let text_offset = (extra == ExtraPipeline::TranslucentPart).then(|| {
            pack.render_pipeline(
                device,
                RenderJob {
                    depth_stencil: job
                        .depth_stencil
                        .clone()
                        .map(|d| wgpu::DepthStencilState { bias: offset, ..d }),
                    ..job.clone()
                },
            )
        });
        let prepass_base = prepass_shaders.is_some().then(|| job.clone());
        (
            layout,
            pack.render_pipeline(device, job),
            sky_parts,
            water_mask,
            no_depth_write,
            text_offset,
            prepass_base,
        )
    });
    let (layout, pipeline, sky_parts, water_mask, no_depth_write, text_offset, prepass_base) =
        match created {
            Ok(created) => created,
            Err(e) => {
                notes.push(format!("{}: skipped: {e}", p.name));
                return None;
            }
        };
    let depth_prepass = prepass_shaders.zip(prepass_base).and_then(|(built, base)| {
        let pre_label = format!("{} (depth pre-pass)", base.label);
        let shaded_label = format!("{} (early-depth)", base.label);
        let (inv_vs, pre_fs, shaded_fs) = checked(device, || {
            (
                make_module(built.vertex, &shaded_label),
                make_module(built.prepass_fragment, &pre_label),
                make_module(built.shaded_fragment, &shaded_label),
            )
        })
        .ok()?;
        let pre_job = RenderJob {
            label: pre_label,
            vs: inv_vs.clone(),
            fs: pre_fs,
            targets: Vec::new(),
            ..base.clone()
        };
        let shaded_job = RenderJob {
            label: shaded_label,
            vs: inv_vs,
            fs: shaded_fs,
            depth_stencil: base.depth_stencil.clone().map(|d| wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Equal),
                ..d
            }),
            ..base
        };
        Some([
            pack.optional_render_pipeline(device, pre_job),
            pack.optional_render_pipeline(device, shaded_job),
        ])
    });
    let interface = &program.interface;
    let missing: Vec<&str> = interface
        .uniforms
        .iter()
        .filter(|u| !u.name.starts_with("hz_") && index(&u.name, &u.ty).is_none())
        .map(|u| u.name.as_str())
        .collect();
    if !missing.is_empty() {
        notes.push(format!(
            "{}: shader defaults or zero: {}",
            p.name,
            missing.join(" ")
        ));
    }
    let image_copies = image_copies(&samplers, &images);
    let atlas_maps = samplers.iter().any(|s| s.atlas_map);
    Some(Pass {
        ubo: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&p.name),
            size: u64::from(interface.uniform_size.max(16)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        uploaded_block: UploadCache::new(),
        block: interface.initial_values.clone(),
        initial_block: interface.initial_values.clone(),
        uniforms: interface
            .uniforms
            .iter()
            .map(|u| (index(&u.name, &u.ty), u.ty.clone(), u.offset))
            .collect(),
        mod_uniforms: interface
            .uniforms
            .iter()
            .filter_map(|u| Some((pack.mod_uniforms.index(&u.name)?, u.ty.clone(), u.offset)))
            .collect(),
        name: p.name,
        group: p.group,
        pipeline: Pipeline::Render(pipeline),
        sky_parts,
        water_mask,
        no_depth_write,
        text_offset,
        depth_prepass,
        layout,
        samplers,
        writes,
        flip,
        depth_linear: depth_linear(interface, pack.shadow_linear),
        shadow_reads: shadow_reads | shadow_images(&images),
        written,
        mipmaps: p.mipmaps,
        mip_reads,
        draw,
        atlas: geometry.and_then(|g| g.atlas.clone()),
        material_maps: geometry.is_some_and(|g| g.material_maps) || atlas_maps,
        paged: false,
        ids: geometry.is_some_and(|g| g.ids.is_some()),
        groups: HashMap::new(),
        portal_groups: HashMap::new(),
        portal_ubo: None,
        copies: (image_buffers(&images)
            | if p.group == Group::Translucent {
                written
            } else {
                0
            })
            & reads,
        reads: reads | image_buffers(&images),
        buffers: !interface.buffers.is_empty(),
        images,
        compute: Vec::new(),
        sink,
        geometry: p.geometry_triangles,
        viewport: (!final_pass && p.scale != [1.0, 0.0, 0.0]).then_some(p.scale),
        overwrite_locations,
        image_copies,
        snapshots: 0,
    })
}

/// The pack's images a pass both samples and stores.
fn image_copies(samplers: &[Binding], images: &[(u32, Image)]) -> u64 {
    samplers
        .iter()
        .filter_map(|s| match s.source {
            Source::Image(k) if images.iter().any(|i| i.1 == Image::Custom(k)) => Some(k),
            _ => None,
        })
        .fold(0, |m, k| m | 1 << k)
}

/// The pass of compute program `c` of a `group` program: `None` (with a note) when wgpu refuses
/// it or it needs what the game can't give.
fn build_compute(
    device: &wgpu::Device,
    name: String,
    group: Group,
    c: horizon_shaders::ComputeProgram,
    formats: &[wgpu::TextureFormat; BUFFERS],
    shadow: Option<&[wgpu::TextureFormat; SHADOW_COLORS]>,
    notes: &mut Vec<String>,
    custom: &[(String, String)],
    pack: &Resources<'_>,
) -> Option<Pass> {
    if let Some(reason) =
        indirect::compute_skip_reason(device, &c, pack.gpu.indirect, |id| pack.buffers.has(id))
    {
        notes.push(format!("{name}: skipped: {reason}"));
        return None;
    }
    let index = |name: &str, ty: &str| {
        pack_uniforms::index(name).or_else(|| custom_index(custom, name, ty))
    };
    let interface = &c.interface;
    let (entries, samplers, slots, reads, shadow_reads, images) = bindings(
        device.features(),
        interface,
        &name,
        group,
        &[],
        None,
        formats,
        shadow,
        notes,
        pack,
    )?;
    let mip_reads = if group.shadow() {
        0
    } else {
        let mip_bindings = horizon_shaders::module_mip_read_bindings(&c.module);
        color_mip_reads(&samplers, &mip_bindings)
    };
    let local = c.module.entry_points[0].workgroup_size;
    let created = checked(device, || {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&name),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&name),
            bind_group_layouts: &[
                Some(&layout),
                None,
                None,
                None,
                (!interface.buffers.is_empty()).then_some(&pack.buffers.layout),
            ],
            ..Default::default()
        });
        let mut module = c.module;
        share_samplers(&mut module, &slots);
        storage_formats_of(&mut module, &entries);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&name),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
        });
        let job = ComputeJob {
            label: name.clone(),
            layout: pipeline_layout,
            module,
        };
        let indirect = c.indirect.map(|r| indirect::Dispatch::new(device, r));
        (layout, pack.compute_pipeline(device, job), indirect)
    });
    let (layout, pipeline, indirect) = match created {
        Ok(created) => created,
        Err(e) => {
            notes.push(format!("{name}: skipped: {e}"));
            return None;
        }
    };
    let written = image_buffers(&images);
    let image_copies = image_copies(&samplers, &images);
    let atlas_maps = samplers.iter().any(|s| s.atlas_map);
    let (before_colors, snapshots) = befores(&images);
    Some(Pass {
        ubo: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&name),
            size: u64::from(interface.uniform_size.max(16)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        uploaded_block: UploadCache::new(),
        block: interface.initial_values.clone(),
        initial_block: interface.initial_values.clone(),
        uniforms: interface
            .uniforms
            .iter()
            .map(|u| (index(&u.name, &u.ty), u.ty.clone(), u.offset))
            .collect(),
        mod_uniforms: interface
            .uniforms
            .iter()
            .filter_map(|u| Some((pack.mod_uniforms.index(&u.name)?, u.ty.clone(), u.offset)))
            .collect(),
        name,
        group,
        pipeline: Pipeline::Compute {
            pipeline,
            groups: c.work_groups,
            render: c.work_groups_render,
            local,
            indirect,
        },
        sky_parts: None,
        water_mask: None,
        no_depth_write: None,
        text_offset: None,
        depth_prepass: None,
        layout,
        samplers,
        writes: Vec::new(),
        flip: 0,
        depth_linear: depth_linear(interface, pack.shadow_linear),
        copies: written & reads | before_colors,
        reads: reads | written,
        shadow_reads: shadow_reads | shadow_images(&images),
        written,
        mipmaps: 0,
        mip_reads,
        draw: false,
        atlas: None,
        material_maps: atlas_maps,
        paged: false,
        ids: false,
        groups: HashMap::new(),
        portal_groups: HashMap::new(),
        portal_ubo: None,
        buffers: !interface.buffers.is_empty(),
        images,
        compute: Vec::new(),
        sink: false,
        geometry: 0,
        image_copies,
        snapshots,
        viewport: None,
        overwrite_locations: 0,
    })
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

    /// Builds the pipelines of `post` for a screen of `screen` format. An error when the pack
    /// can't show anything on the screen: the game turns it off, as a pack that fails to load.
    ///
    /// The pack is laid out first and its pipelines are made after, all at once (`compile`).
    /// When wgpu or the driver refuses one, the pack is built again a program at a time, so that
    /// the program is skipped with its note as it always was.
    ///
    /// `cancel` set (the pack isn't wanted any more) stops the build between programs: a refusal
    /// whose `is_cancelled` is true.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        post: Post,
        screen: wgpu::TextureFormat,
        world: World<'_>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, Refused> {
        use std::sync::atomic::Ordering;
        blend_capability::check(
            post.per_buffer_blending_required,
            adapter.get_downlevel_capabilities().flags,
        )?;
        let spare = (post.clone(), world.clone());
        let (built, jobs) = Self::build(device, queue, adapter, post, screen, world, true, cancel)?;
        let refused = compile(device, &jobs, cancel);
        // Some pipelines may be left unmade: the pack can't draw.
        if cancel.load(Ordering::Relaxed) {
            return Err(Refused::cancelled(built.notes));
        }
        let Some((program, refused)) = refused else {
            return Ok(built);
        };
        log::warn!(
            "shader pack: {program} was refused ({refused}): building it again a program at a time"
        );
        drop((built, jobs));
        let (post, world) = spare;
        Self::build(device, queue, adapter, post, screen, world, false, cancel)
            .map(|(built, _)| built)
    }

    /// `new`'s work: with `defer`, the pipelines are left to make (the jobs returned).
    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        mut post: Post,
        screen: wgpu::TextureFormat,
        world: World<'_>,
        defer: bool,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(Self, Vec<Job>), Refused> {
        // What the pack's shaders need of its storage buffers, before its parts move out.
        let minimums = post.buffer_minimums();
        let features = device.features();
        let formats: [wgpu::TextureFormat; BUFFERS] = std::array::from_fn(|i| {
            let f = post.config.buffers[i].format;
            snorm_format(f, features, adapter)
                .unwrap_or_else(|| target_format(f, features, adapter))
        });
        let sky_clear = Some(&post.config.buffers[0])
            .filter(|b| b.clear)
            .and_then(|b| b.clear_color);
        // A three-channel buffer reads alpha 1 whatever is written or cleared, as in Iris: its
        // passes leave alpha alone, and its clears and first contents set it to 1.
        let rgb = (0..BUFFERS)
            .filter(|&i| post.config.buffers[i].format.channels == 3)
            .fold(0u16, |m, i| m | 1 << i);
        // A small packed format's buffer reads back fewer bits, as in Iris: its clears and
        // what its passes write keep only those.
        let packed: [Option<[u8; 4]>; BUFFERS] =
            std::array::from_fn(|i| packed::bits(post.config.buffers[i].format));
        let clears = std::array::from_fn(|i| {
            let b = &post.config.buffers[i];
            b.clear.then(|| {
                let mut c = (b.clear_color).unwrap_or(if i == 1 { [1.0; 4] } else { [0.0; 4] });
                if rgb & 1 << i != 0 {
                    c[3] = 1.0;
                }
                packed[i].map_or(c, |bits| packed::quantise(c, bits))
            })
        });
        let mut notes = post.notes;
        notes.extend(post.config.notes);
        let mut sizes = post.sizes;
        // The blit writes colortex0 beside the depth buffer, at the render size.
        if sizes[0].take().is_some() {
            notes.push("size.buffer.colortex0: colortex0 keeps the render size".into());
        }
        let textures = pack_textures::upload(device, queue, post.textures, &mut notes);
        let shadow_config = post.config.shadow.clone();
        let noise_size = post.config.noise_resolution.unwrap_or(256);
        let half_lives = post.config.half_lives;
        for (name, ticks) in horizon_shaders::HALF_LIVES.iter().zip(half_lives) {
            if let Some(t) = ticks {
                notes.push(format!("`{name}` is {t} ticks"));
            }
        }
        // shadowcolor2 to 7 only for a pack that names `HIGHER_SHADOWCOLOR`.
        let shadow_colors = (1u16 << post.shadow_colors) - 1;
        let mut custom = post.custom;
        let custom_names: Vec<(String, String)> = (custom.uniforms())
            .map(|(name, ty)| (name.to_owned(), ty.to_owned()))
            .collect();
        // A first run finds the names neither the frame nor the pack defines.
        custom.eval(0.0, &pack_uniforms::zero);
        // Its zeros are no start for `smooth`: the first frame's values are, as in Iris.
        custom.restart_smoothing();
        if !custom.notes.is_empty() {
            notes.push(format!("custom uniforms: {}", custom.notes.join("; ")));
            custom.notes.clear();
        }
        let mask =
            |flips: &[(u32, bool)]| flips.iter().filter(|f| f.1).fold(0u16, |m, f| m | 1 << f.0);
        let used = std::cell::Cell::new(1u16);
        // Buffers some pass draws into the "alt" side of, or flips: only these get a B texture.
        let doubled = std::cell::Cell::new(mask(&post.deferred_pre) | mask(&post.composite_pre));
        let shadow_doubled = std::cell::Cell::new(0u16);
        let draws = DrawUniforms::new(device);
        // The shadow buffers' formats when the shadow pass runs; their programs see them as
        // buffers 0 to 7.
        let shadow_formats: Option<[wgpu::TextureFormat; SHADOW_COLORS]> =
            post.shadow_pass.then(|| {
                std::array::from_fn(|n| {
                    target_format(shadow_config.colors[n].format, features, adapter)
                })
            });
        let shadow_space: [wgpu::TextureFormat; BUFFERS] = std::array::from_fn(|i| {
            shadow_formats
                .filter(|_| i < SHADOW_COLORS)
                .map_or(formats[i], |f| f[i])
        });
        let (mut storage, mut copied, mut image_copied, mut snapshotted) = (0u16, 0u16, 0u64, 0u64);
        let gpu = Gpu::of(adapter, features);
        if !gpu.compute {
            notes.push("this GPU has no compute shaders: compute programs are skipped".into());
        }
        // An image this device can't make or store into: the programs using it are skipped.
        let mut image_defs = std::mem::take(&mut post.images);
        let mut left_out = Vec::new();
        let packed_float = gpu.storable(adapter, wgpu::TextureFormat::Rg11b10Ufloat, features);
        image_defs.retain(|def| {
            let made = pack_images::makeable(device, def, packed_float).and_then(|()| {
                if gpu.storable(
                    adapter,
                    pack_images::format(def.format, packed_float),
                    features,
                ) {
                    Ok(())
                } else {
                    Err("this GPU can't store into its format".into())
                }
            });
            if let Err(e) = &made {
                notes.push(format!("image `{}`: {e}", def.name));
                left_out.push(def.clone());
            }
            made.is_ok()
        });
        // A mask of a pass's images holds this many.
        let kept = image_defs.len().min(pack_images::IMAGES);
        for def in image_defs.drain(kept..) {
            notes.push(format!(
                "image `{}`: past the {} images a pack may have",
                def.name,
                pack_images::IMAGES
            ));
            left_out.push(def);
        }
        let images = pack_images::images(image_defs, packed_float);
        let mut objects = std::mem::take(&mut post.buffer_objects);
        if gpu.storage_stages().is_empty() {
            objects.clear();
        }
        let buffers = pack_images::Buffers::new(device, objects, minimums, gpu.storage_stages());
        let storable = (0..BUFFERS)
            .filter(|&i| gpu.storable(adapter, formats[i], features))
            .fold(0u16, |m, i| m | 1 << i);
        let indices = gpu.vertex_storage.then(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Shader pack geometry indices"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            })
        });
        let mut mod_depth_ids: Vec<String> = Vec::new();
        let mut ensure_aux_depth = |id: &str| -> usize {
            if let Some(pos) = mod_depth_ids.iter().position(|existing| existing == id) {
                pos
            } else {
                let idx = mod_depth_ids.len();
                mod_depth_ids.push(id.to_owned());
                idx
            }
        };
        let mod_depth_samplers: Vec<(String, usize)> = post
            .mod_depth_samplers
            .iter()
            .map(|(sampler, id)| (sampler.clone(), ensure_aux_depth(id)))
            .collect();
        let mod_uniform_store = mod_bindings::ModUniformStore::new(
            &post.mod_uniform_previous,
            crate::mod_pipelines::registered()
                .iter()
                .filter_map(|p| p.pack_binding.as_ref())
                .flat_map(|b| b.frame_uniforms.iter().map(|u| u.name.clone())),
        );
        let stand_ins = std::cell::RefCell::new(Vec::new());
        let pack = Resources {
            textures: &textures,
            images: &images,
            left_out: &left_out,
            buffers: &buffers,
            indices: indices.as_ref(),
            gpu,
            storable,
            shadow_storable: shadow_formats.map_or(0, |formats| {
                (0..SHADOW_COLORS)
                    .filter(|&i| gpu.storable(adapter, formats[i], features))
                    .fold(0, |mask, i| mask | 1 << i)
            }),
            shadow_colors,
            unblendable: (formats.iter().chain(shadow_formats.iter().flatten()))
                .copied()
                .filter(|&f| {
                    gpu.adapter_formats
                        && !(adapter.get_texture_format_features(f).flags)
                            .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
                })
                .collect(),
            rgb,
            packed,
            released: std::cell::Cell::new(("", 0)),
            stand_ins: &stand_ins,
            shadow_linear: (0..2)
                .filter(|&n| !shadow_config.nearest[n])
                .fold(0, |m, n| m | 1 << n),
            jobs: defer.then(Default::default),
            mod_depth_samplers: &mod_depth_samplers,
            mod_uniforms: &mod_uniform_store,
        };
        // Both pulling paths use the same set 3. Only flat draws use the origin table.
        let block_ids = world
            .terrain
            .as_ref()
            .filter(|_| !world.sprite_rects.is_empty())
            .map(|_| {
                block_ids(device, queue, world.block_ids, world.sprite_rects).ok_or_else(|| {
                    Refused {
                        reason: "terrain source tables could not be allocated".into(),
                        notes: notes.clone(),
                    }
                })
            })
            .transpose()?;
        // The next pass built also gets a depth-only pipeline for the boats' water patches, or
        // one without depth writes for the beams' glow.
        let extra_next = std::cell::Cell::new(ExtraPipeline::None);
        let notes = std::cell::RefCell::new(notes);
        // Geometry (including mod draws) runs between post stages, and compute stages may run
        // before their parent draw. Neither is an unconditional full-target replacement.
        let mut geometry_or_compute = 0u16;
        let mut build = |mut p: horizon_shaders::PostProgram, geometry: Option<&Geometry<'_>>| {
            // Not wanted any more: the rest is skipped and the build refused below.
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return None;
            }
            let in_shadow = p.group.shadow();
            let mut compute = std::mem::take(&mut p.compute);
            if !gpu.compute {
                compute.clear();
                p.program.as_ref()?;
            }
            let group = p.group;
            let stage = pack_textures::stage(group);
            if pack.released.get().0 != stage {
                pack.released.set((stage, 0));
            }
            let mut computes: Vec<Pass> = compute
                .into_iter()
                .filter_map(|(name, c)| {
                    build_compute(
                        device,
                        name,
                        group,
                        c,
                        if in_shadow { &shadow_space } else { &formats },
                        shadow_formats.as_ref(),
                        &mut notes.borrow_mut(),
                        &custom_names,
                        &pack,
                    )
                })
                .collect();
            let mut pass = if p.program.is_none() {
                // Compute stages only: the last is the pass, the others run before it.
                let mut last = computes.pop()?;
                last.compute = computes;
                computes = Vec::new();
                last
            } else {
                build_pass(
                    device,
                    p,
                    if in_shadow { &shadow_space } else { &formats },
                    shadow_formats.as_ref(),
                    screen,
                    &mut notes.borrow_mut(),
                    geometry,
                    &custom_names,
                    &draws.layout,
                    &pack,
                    extra_next.get(),
                )?
            };
            pass.compute.append(&mut computes);
            // A pass's attachments share a size: the depth buffer's, for the passes that draw
            // the world.
            let size =
                |b: usize| sizes[b].unwrap_or(horizon_shaders::BufferSize::Relative([1.0; 2]));
            let depth = matches!(group, Group::Gbuffers | Group::Translucent);
            let mut written = pass.writes.iter().map(|w| size(w.1));
            let first = if depth {
                Some(horizon_shaders::BufferSize::Relative([1.0; 2]))
            } else {
                written.next()
            };
            // Sizes of one kind that differ never meet. A size relative to the render size and
            // one in pixels can: the pass then draws while they resolve to one size
            // (`PackPost::sizes_differ`). Iris 1.11.7 drew a composite program writing
            // colortex2 at `0.25 0.25` and colortex3 at `320 180` at 1280×720 (#10454).
            let apart = |s: horizon_shaders::BufferSize| {
                first.is_some_and(|f| {
                    f != s && (depth || std::mem::discriminant(&f) == std::mem::discriminant(&s))
                })
            };
            if !in_shadow && group != Group::Final && written.any(apart) {
                notes.borrow_mut().push(format!(
                    "{}: writes buffers of different sizes (size.buffer); skipped",
                    pass.name
                ));
                return None;
            }
            // Composite-style programs draw into the "alt" side of what they write; gbuffers,
            // shadow and `final` programs write in place, compute programs through images.
            let alt = if geometry.is_none()
                && group != Group::Final
                && matches!(pass.pipeline, Pipeline::Render(_))
            {
                pass.written
            } else {
                0
            };
            if in_shadow {
                shadow_doubled.set(shadow_doubled.get() | alt);
            } else {
                doubled.set(doubled.get() | alt);
            }
            for p in std::iter::once(&pass).chain(&pass.compute) {
                let (stage, flipped) = pack.released.get();
                pack.released.set((stage, flipped | p.flip));
                if in_shadow {
                    shadow_doubled.set(shadow_doubled.get() | p.flip);
                } else {
                    used.set(used.get() | p.reads | p.written | p.flip);
                    doubled.set(doubled.get() | p.flip);
                    if geometry.is_some() || matches!(p.pipeline, Pipeline::Compute { .. }) {
                        geometry_or_compute |= p.reads | p.written;
                    }
                }
                storage |= image_buffers(&p.images);
                image_copied |= p.image_copies;
                snapshotted |= p.snapshots;
                copied |= p.copies;
            }
            Some(pass)
        };
        let terrain_geometry = world.terrain.as_ref().map(|g| Geometry {
            buffers: g.buffers,
            table: g.table,
            depth_write: g.depth_write,
            atlas: g.atlas.clone(),
            material_maps: g.material_maps,
            ids: block_ids.as_ref().map(|i| &i.0),
            cull: g.cull,
        });
        let split = post.terrain.is_some() && post.terrain_cutout.is_some();
        let prepass_extra = if super::tiled_solid_gpu(&adapter.get_info())
            && features.contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST)
        {
            ExtraPipeline::TerrainDepthPrepass
        } else {
            ExtraPipeline::None
        };
        extra_next.set(prepass_extra);
        let mut terrain = post
            .terrain
            .zip(terrain_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        extra_next.set(prepass_extra);
        let mut terrain_cutout = post
            .terrain_cutout
            .zip(terrain_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        extra_next.set(ExtraPipeline::None);
        let water = post
            .water
            .zip(terrain_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        // The shadow pass draws terrain faces from both sides, as Iris 1.11.7 does (#9033): a
        // cave ceiling faces away from the sun, and is often all that shadows the cave.
        let shadow_geometry = terrain_geometry.as_ref().map(|g| Geometry {
            buffers: g.buffers,
            table: g.table,
            depth_write: g.depth_write,
            atlas: g.atlas.clone(),
            material_maps: g.material_maps,
            ids: g.ids,
            cull: false,
        });
        let shadow_split = post.shadow.is_some() && post.shadow_cutout.is_some();
        let mut shadow_plain = post.shadow_plain;
        let shadow_note_start = notes.borrow().len();
        let mut shadow_terrain = post
            .shadow
            .zip(shadow_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        let shadow_note_end = notes.borrow().len();
        // A GPU whose output limit refuses combined `shadow` with the per-part `hz_cutout`
        // varying falls back to `Post::shadow_plain` rather than losing terrain shadows.
        let plain_shadow = shadow_terrain
            .is_none()
            .then(|| shadow_plain.take())
            .flatten();
        let plain_shadow_name = plain_shadow.as_ref().map(|p| p.name.clone());
        shadow_terrain = shadow_terrain.or_else(|| {
            plain_shadow
                .zip(shadow_geometry.as_ref())
                .and_then(|(p, g)| build(p, Some(g)))
        });
        if shadow_terrain.is_some()
            && let Some(name) = plain_shadow_name
        {
            let skipped = format!("{name}: skipped: ");
            if let Some(n) = notes.borrow_mut()[shadow_note_start..shadow_note_end]
                .iter_mut()
                .rev()
                .find(|n| n.starts_with(&skipped))
            {
                *n = format!(
                    "{name}: shadow terrain with uniform cutout alpha test, as the GPU refused \
                     the per-part varying ({})",
                    &n[skipped.len()..]
                );
            }
        }
        let mut shadow_terrain_cutout = post
            .shadow_cutout
            .zip(shadow_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        // A GPU that refuses translucent terrain's program with the boats' water patches gets it
        // without them (`Post::shadow_water_plain`), rather than no translucent shadows at all.
        let mut plain = post.shadow_water_plain;
        let water_note_start = notes.borrow().len();
        let shadow_water = post
            .shadow_water
            .zip(shadow_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        let water_note_end = notes.borrow().len();
        let unpatched = shadow_water.is_none().then(|| plain.take()).flatten();
        let unpatched_name = unpatched.as_ref().map(|p| p.name.clone());
        let shadow_water = shadow_water.or_else(|| {
            unpatched
                .zip(shadow_geometry.as_ref())
                .and_then(|(p, g)| build(p, Some(g)))
        });
        if shadow_water.is_some()
            && let Some(name) = unpatched_name
        {
            let skipped = format!("{name}: skipped: ");
            if let Some(n) = notes.borrow_mut()[water_note_start..water_note_end]
                .iter_mut()
                .rev()
                .find(|n| n.starts_with(&skipped))
            {
                *n = format!(
                    "{name}: translucent terrain without the boats' water patches, as the GPU \
                     refused it with them ({})",
                    &n[skipped.len()..]
                );
            }
        }
        let (hides_sky, hides_celestial) = (post.sky.is_some(), post.sky_textured.is_some());
        let sky = (post.sky.is_some() || post.sky_textured.is_some()).then(|| {
            let geometry = PackSky::new(device);
            let basic = Geometry {
                buffers: &PackSky::buffers(),
                table: Some(&geometry.layout),
                depth_write: false,
                atlas: None,
                material_maps: false,
                ids: None,
                cull: false,
            };
            let basic = post.sky.and_then(|p| build(p, Some(&basic)));
            let textured = Geometry {
                buffers: &PackSky::celestial_buffers(),
                table: None,
                depth_write: false,
                atlas: world.celestial.clone(),
                material_maps: false,
                ids: None,
                cull: false,
            };
            let textured = post.sky_textured.and_then(|p| build(p, Some(&textured)));
            Sky {
                geometry,
                basic,
                textured,
            }
        });
        let sky = sky.filter(|s| s.basic.is_some() || s.textured.is_some());
        let programs = [
            post.entities,
            post.block,
            post.entities_translucent,
            post.particles,
            post.damaged_block,
            post.beacon_beam,
            post.block_translucent,
            post.particles_translucent,
        ];
        let mut late = [
            false,
            false,
            post.translucent_late,
            post.particles_late,
            false,
            true,
            post.translucent_late,
            true,
        ];
        let shadow_only = (post.shadow_only_player, post.shadow_only_lit_blocks);
        let shadow_programs = [post.shadow_entities, post.shadow_block];
        let entity_vertices = (programs.iter().chain(&shadow_programs))
            .any(Option::is_some)
            .then(|| PackEntities::new(device, &draws.layout));
        let entity_buffers = super::pack_entities::buffers();
        let entity_geometry = entity_vertices.as_ref().map(|e| Geometry {
            buffers: &entity_buffers,
            table: Some(&e.table),
            depth_write: true,
            atlas: world.celestial.clone(),
            material_maps: false,
            ids: None,
            cull: false,
        });
        // Programs drawing the shared atlas's geometry read its paged maps (`pack_entities::inputs`).
        let paged = |pass: Option<Pass>| {
            pass.map(|mut pass| {
                pass.paged = true;
                pass
            })
        };
        let mut kind = 0;
        let entity_passes = programs.map(|p| {
            // The entity program draws the boats, and their water patches (`Draw::water_mask`);
            // the beam program the beams' cores, and their glow (`Draw::no_depth_write`); the
            // block program block entities, and banner patterns after them.
            extra_next.set(match kind {
                super::pack_entities::ENTITY => ExtraPipeline::WaterMask,
                super::pack_entities::BLOCK => ExtraPipeline::TranslucentPart,
                super::pack_entities::BEAM => ExtraPipeline::NoDepthWrite,
                _ => ExtraPipeline::None,
            });
            kind += 1;
            p.zip(entity_geometry.as_ref()).and_then(|(p, g)| {
                if p.name == "gbuffers_damagedblock" {
                    let decal = Geometry {
                        buffers: g.buffers,
                        table: g.table,
                        depth_write: false,
                        atlas: g.atlas.clone(),
                        material_maps: g.material_maps,
                        ids: g.ids,
                        cull: false,
                    };
                    paged(build(p, Some(&decal)))
                } else {
                    paged(build(p, Some(g)))
                }
            })
        });
        // Translation alone is insufficient: a refused GPU pipeline must retain the
        // legacy single particle pass and its timing as well as its geometry grouping.
        if entity_passes[super::pack_entities::PARTICLE_TRANSLUCENT].is_some() {
            late[super::pack_entities::PARTICLE] = false;
        }
        extra_next.set(ExtraPipeline::None);
        let shadow_entities = shadow_programs.map(|p| {
            p.zip(entity_geometry.as_ref())
                .and_then(|(p, g)| paged(build(p, Some(g))))
        });
        let entities = entity_vertices
            .filter(|_| (entity_passes.iter().chain(&shadow_entities)).any(Option::is_some))
            .map(|geometry| Entities {
                geometry,
                passes: entity_passes,
                late,
                shadow: shadow_entities,
                only: shadow_only,
            });
        let cloud_geometry = world.clouds.map(|layout| Geometry {
            buffers: &entity_buffers,
            table: Some(layout),
            depth_write: true,
            atlas: world.celestial.clone(),
            material_maps: false,
            ids: None,
            cull: false,
        });
        let hides_clouds = post.clouds_off || post.clouds.is_some() && cloud_geometry.is_some();
        // Rain and snow test depth but never write it: Iris 1.11.7 left none of either in
        // `depthtex0`, whatever `rain.depth` said (probe packs of ours, #10492).
        let weather_geometry = world.weather.then(|| Geometry {
            buffers: &entity_buffers,
            table: None,
            depth_write: false,
            atlas: None,
            material_maps: false,
            ids: None,
            cull: false,
        });
        let hand_geometry = world
            .hand
            .then(|| super::pack_hand::PackHand::new(device, &draws.layout));
        let hand = post.hand.zip(hand_geometry).and_then(|(p, geometry)| {
            let g = Geometry {
                buffers: &entity_buffers,
                table: Some(&geometry.layout),
                depth_write: true,
                atlas: world.celestial.clone(),
                material_maps: false,
                ids: None,
                cull: false,
            };
            paged(build(p, Some(&g))).map(|pass| (pass, geometry))
        });
        // Translucent held items, drawn from the hand's own buffer.
        let hand_water = post.hand_water.and_then(|p| {
            let (_, geometry) = hand.as_ref()?;
            let g = Geometry {
                buffers: &entity_buffers,
                table: Some(&geometry.layout),
                depth_write: true,
                atlas: world.celestial.clone(),
                material_maps: false,
                ids: None,
                cull: false,
            };
            paged(build(p, Some(&g)))
        });
        let weather = post
            .weather
            .zip(weather_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)))
            .map(|rain| {
                let mut snow = rain.clone();
                snow.name = format!("{} (snow)", rain.name);
                // Each kind binds its own uniform block, so the two passes no longer share a
                // buffer whose contents the other kind can overwrite.
                snow.ubo = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Shader pack weather (snow)"),
                    size: rain.ubo.size(),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                snow.portal_ubo = None;
                snow.uploaded_block = UploadCache::new();
                [rain, snow]
            });
        let clouds = post
            .clouds
            .zip(cloud_geometry.as_ref())
            .and_then(|(p, g)| build(p, Some(g)));
        let line_buffers = [Some(super::pack_lines::layout())];
        let line_geometry = Geometry {
            buffers: &line_buffers,
            table: None,
            depth_write: false,
            atlas: None,
            material_maps: false,
            ids: None,
            cull: false,
        };
        let lines = post.lines.and_then(|p| build(p, Some(&line_geometry)));
        // Developers' aid: `HORIZON_SHADER_PACK_SKIP=composite,final` leaves programs out.
        let skip = std::env::var("HORIZON_SHADER_PACK_SKIP").unwrap_or_default();
        let passes =
            flip_carry::build_passes(post.programs, &skip, &used, &doubled, &pack.released, |p| {
                build(p, None)
            });
        let mod_vertex_attrs = wgpu::vertex_attr_array![0=>Float32x3, 1=>Float32x2, 2=>Unorm8x4];
        let mod_vertex_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<super::mod_pipelines::PipelineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &mod_vertex_attrs,
        })];
        let mut mod_passes = Vec::new();
        for mp in post.mod_programs {
            // Shadow maps and frame-sized auxiliary depths have different extents.
            if mp.slot == horizon_shaders::ModPassSlot::Shadow
                && (shadow_formats.is_none() || mp.depth_target_id.is_some())
            {
                continue;
            }
            extra_next.set(ExtraPipeline::Mod {
                through_walls: mp.through_walls,
                bias: mp.depth_bias.map(|bias| DepthConvention::Pack.bias(bias)),
            });
            let aux_depth = mp.depth_target_id.as_deref().map(&mut ensure_aux_depth);
            let geom = Geometry {
                buffers: &mod_vertex_buffers,
                table: None,
                depth_write: mp.write_depth,
                atlas: world.celestial.clone(),
                material_maps: false,
                ids: None,
                cull: false,
            };
            if let Some(pass) = build(mp.program, Some(&geom)) {
                if let Some(idx) = aux_depth
                    && pass
                        .samplers
                        .iter()
                        .any(|s| s.source == Source::ModDepth(idx))
                {
                    log::warn!("{}: mod program samples its own depth attachment", mp.id);
                    continue;
                }
                mod_passes.push(mod_bindings::ModPass {
                    pipeline_slot: mp.pipeline_slot,
                    slot: mp.slot,
                    pass,
                    aux_depth,
                });
            }
        }
        let mut bound_mod_slots: Vec<usize> = mod_passes.iter().map(|m| m.pipeline_slot).collect();
        bound_mod_slots.sort_unstable();
        bound_mod_slots.dedup();
        // The screen gets colortex0 through `final`, or else through Horizon's copy, which reads
        // floats: an integer colortex0 (`RGBA32UI`...) with no `final` left to draw can't reach
        // it (#9165).
        let shows = flip_carry::shows(&passes);
        if !shows && !holds_floats(formats[0]) {
            return Err(Refused {
                reason: format!(
                    "colortex0 has an integer format ({:?}) and no `final` program draws it to \
                     the screen",
                    formats[0]
                ),
                notes: notes.take(),
            });
        }
        let shadow_comp = flip_carry::build_shadow_passes(
            post.shadow_comp,
            &skip,
            &shadow_doubled,
            &pack.released,
            |p| build(p, None),
        );
        drop(build);
        let mut notes = notes.into_inner();
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Refused::cancelled(notes));
        }
        let stand_ins = pack_images::stand_ins(device, stand_ins.take());
        // Terrain in two parts draws both or neither: one alone would leave the other part's
        // terrain undrawn. Without either, the game draws all terrain, as when the terrain
        // program of a pack that doesn't split can't draw.
        if split
            && terrain.is_some() != terrain_cutout.is_some()
            && let Some(p) = terrain.take().or(terrain_cutout.take())
        {
            notes.push(format!(
                "{}: the other part of terrain can't draw; the game draws all terrain",
                p.name
            ));
        }
        match (&terrain, &terrain_cutout) {
            (Some(t), None) => notes.push(format!("terrain draws with {}", t.name)),
            (t, Some(c)) => {
                if let Some(t) = t {
                    notes.push(format!("solid terrain draws with {}", t.name));
                }
                notes.push(format!("cutout terrain draws with {}", c.name));
            }
            (None, None) => {}
        }
        if shadow_split
            && shadow_terrain.is_some() != shadow_terrain_cutout.is_some()
            && let Some(p) = shadow_terrain.take().or(shadow_terrain_cutout.take())
        {
            notes.push(format!(
                "{}: the other part of shadow terrain can't draw; the shadow map stays clear",
                p.name
            ));
        }
        match (&shadow_terrain, &shadow_terrain_cutout) {
            (Some(t), None) => notes.push(format!("terrain casts shadows with {}", t.name)),
            (t, Some(c)) => {
                if let Some(t) = t {
                    notes.push(format!("solid terrain casts shadows with {}", t.name));
                }
                notes.push(format!("cutout terrain casts shadows with {}", c.name));
            }
            (None, None) => {}
        }
        if let Some(p) = &shadow_water {
            notes.push(format!("translucent terrain casts shadows with {}", p.name));
        }
        if let Some(w) = &water {
            notes.push(format!("translucent terrain draws with {}", w.name));
        }
        // Timed (and labelled) apart from the solid shadow pass that runs the same program.
        let mut shadow_water = shadow_water;
        if let Some(p) = &mut shadow_water {
            p.name.push_str(" (translucent)");
        }
        for (part, pass) in sky
            .iter()
            .flat_map(|s| [("sky", &s.basic), ("sun and moon", &s.textured)])
        {
            if let Some(p) = pass {
                notes.push(format!("the {part} draw with {}", p.name));
            }
        }
        let parts = [
            "entities",
            "block entities",
            "translucent entities",
            "particles",
        ];
        if let Some(l) = &lines {
            notes.push(format!("the block outline draws with {}", l.name));
        }
        if let Some(c) = &clouds {
            notes.push(format!("clouds draw with {}", c.name));
        }
        if let Some((h, _)) = &hand {
            notes.push(format!("the hand draws with {}", h.name));
        }
        if let Some(h) = &hand_water {
            notes.push(format!("translucent held items draw with {}", h.name));
        }
        if let Some([w, _]) = &weather {
            notes.push(format!("rain and snow draw with {}", w.name));
        }
        for (part, pass) in entities.iter().flat_map(|e| parts.iter().zip(&e.passes)) {
            if let Some(p) = pass {
                notes.push(format!("{part} draw with {}", p.name));
            }
        }
        // Timed (and labelled) apart from the terrain's shadow pass, which may run the same
        // program.
        let mut entities = entities;
        for e in entities.iter_mut() {
            let only = [
                (e.only.0, " (only the player)"),
                (e.only.1, " (only those that emit light)"),
            ];
            for ((part, pass), (only, which)) in parts.iter().zip(&mut e.shadow).zip(only) {
                if let Some(p) = pass {
                    let which = if only { which } else { "" };
                    notes.push(format!("{part}{which} cast shadows with {}", p.name));
                    p.name.push_str(&format!(" ({part})"));
                }
            }
        }
        let reads_depth = |source| {
            passes
                .iter()
                .filter(|p| matches!(p.group, Group::Deferred | Group::Composite | Group::Final))
                .chain(&water)
                .chain(weather.iter().take(1).flatten())
                .chain(mod_passes.iter().map(|m| &m.pass))
                .flat_map(|p| std::iter::once(p).chain(&p.compute))
                .any(|p| p.samplers.iter().any(|s| s.source == source))
        };
        let reads_depth2 = reads_depth(Source::Depth2);
        // A stage-2 fallback can write depth even without a water or hand program.
        let depth1 = reads_depth(Source::Depth1) || (hand.is_none() && reads_depth2);
        let depth2 = hand.is_some() && reads_depth2;
        let water_mask = (water.iter())
            .flat_map(|p| &p.samplers)
            .any(|s| s.source == Source::WaterMask);
        let every_pass = || {
            (passes
                .iter()
                .chain(&shadow_comp)
                .chain(&terrain)
                .chain(&terrain_cutout)
                .chain(&water))
            .chain(
                shadow_terrain
                    .iter()
                    .chain(&shadow_terrain_cutout)
                    .chain(&shadow_water),
            )
            .chain(sky.iter().flat_map(|s| s.basic.iter().chain(&s.textured)))
            .chain(entities.iter().flat_map(|e| e.passes.iter().flatten()))
            .chain(entities.iter().flat_map(|e| e.shadow.iter().flatten()))
            .chain(&clouds)
            .chain(&lines)
            .chain(weather.iter().flatten())
            .chain(hand.iter().map(|h| &h.0))
            .chain(&hand_water)
            .chain(mod_passes.iter().map(|m| &m.pass))
        };
        let aux_depth_sampled: Vec<bool> = (0..mod_depth_ids.len())
            .map(|idx| {
                mod_passes.iter().any(|m| m.aux_depth == Some(idx))
                    || every_pass()
                        .flat_map(|p| std::iter::once(p).chain(&p.compute))
                        .any(|p| p.samplers.iter().any(|s| s.source == Source::ModDepth(idx)))
            })
            .collect();
        let shadow_targets = shadow_formats.map(|f| {
            let shadow_passes = || every_pass().flat_map(|p| std::iter::once(p).chain(&p.compute));
            let colors = shadow_passes().fold(0u16, |m, p| {
                let own = if p.group.shadow() {
                    p.reads | p.written | p.flip
                } else {
                    0
                };
                m | own | p.shadow_reads | shadow_images(&p.images)
            }) & shadow_colors;
            let storage = shadow_passes().fold(0, |mask, p| mask | shadow_images(&p.images));
            // Any shadowcolor sampled by a pre-`clear_rest` shadow geometry pass before an
            // always-opened terrain shadow pass writes (and clears) it must clear in
            // `begin_frame`, so the sampler reads the clear colour instead of last frame's data.
            let mut shadow_written = 0u16;
            let mut shadow_pre_read = 0u16;
            for p in [&shadow_terrain, &shadow_terrain_cutout].into_iter().flatten() {
                shadow_pre_read |= (p.reads | p.shadow_reads) & !shadow_written;
                shadow_written |= p.written;
            }
            for p in entities.iter().flat_map(|e| e.shadow.iter().flatten()) {
                shadow_pre_read |= (p.reads | p.shadow_reads) & !shadow_written;
            }
            let copied = shadow_passes().fold(0, |mask, p| mask | shadow_copies(p));
            let image_sink = shadow_passes().any(|p| p.group.shadow() && p.sink);
            let depth1 = every_pass()
                .flat_map(|p| &p.samplers)
                .any(|s| matches!(s.source, Source::ShadowDepth(1, _)));
            let t = super::pack_shadow::ShadowTargets::new(
                device,
                &shadow_config,
                f,
                colors,
                shadow_doubled.get() & colors,
                depth1,
                storage,
                storage | shadow_pre_read,
                copied,
                image_sink,
            );
            notes.push(format!(
                "shadow map {0}x{0} over {2} blocks, sunPathRotation {3}, shadowcolor buffers {colors:#b} (two textures: {4:#b}){1}",
                t.size,
                if depth1 { ", shadowtex1" } else { "" },
                shadow_config.distance,
                shadow_config.sun_path_rotation,
                shadow_doubled.get() & colors,
            ));
            t
        });
        log::info!(
            "shader pack: colortex buffers {:#b}, with two textures {:#b}",
            used.get(),
            doubled.get() & used.get()
        );
        // Any program can leave pixels untouched. Composite-style passes also write the
        // alternate image, so their first write does not replace the main image's clear.
        let mut cleared = Vec::new();
        for b in 1..BUFFERS {
            let bit = 1u16 << b;
            let touched = |p: &&Pass| (p.reads | p.flip | p.written) & bit != 0;
            // Gbuffers passes cover part of their targets: a clear is needed if they touch it.
            let first = sky
                .iter()
                .flat_map(|s| s.basic.iter().chain(&s.textured))
                .chain(&terrain)
                .chain(&terrain_cutout)
                .chain(entities.iter().flat_map(|e| e.passes.iter().flatten()))
                .chain(&clouds)
                .chain(&lines)
                .chain(&water)
                .chain(weather.iter().take(1).flatten())
                .chain(hand.iter().map(|h| &h.0))
                .chain(&hand_water)
                .chain(
                    mod_passes
                        .iter()
                        .filter(|m| m.slot != horizon_shaders::ModPassSlot::Shadow)
                        .map(|m| &m.pass),
                )
                .find(touched)
                .map(|_| true)
                .or_else(|| passes.iter().find(touched).map(|_| true));
            if clears[b].is_some() && first == Some(true) {
                cleared.push(b);
            }
        }
        // Terrain tests against the world's depth (entities...), so the blit copies it then.
        let blit_depth = !mod_passes.is_empty()
            || terrain.is_some()
            || terrain_cutout.is_some()
            || water.is_some()
            || sky.is_some()
            || entities.as_ref().is_some_and(Entities::drawn)
            || clouds.is_some()
            || lines.is_some()
            || weather.is_some()
            || hand.is_some()
            || passes
                .iter()
                .flat_map(|p| std::iter::once(p).chain(&p.compute))
                .any(|p| {
                    p.samplers.iter().any(|s| {
                        matches!(s.source, Source::Depth | Source::Depth1 | Source::Depth2)
                    })
                });
        // Buffers of a size of their own clear apart from the blit, which writes colortex0.
        let (mut cleared, mut other_clears): (Vec<usize>, Vec<usize>) =
            cleared.into_iter().partition(|&b| sizes[b].is_none());
        let limits = device.limits();
        let max_attachments = (limits.max_color_attachments as usize).min(8);
        let mut bytes = attachment_bytes(0, formats[0]);
        let mut attachments = 1;
        cleared.retain(|&b| {
            let next = attachment_bytes(bytes, formats[b]);
            if attachments < max_attachments && next <= limits.max_color_attachment_bytes_per_sample
            {
                attachments += 1;
                bytes = next;
                true
            } else {
                other_clears.push(b);
                false
            }
        });
        let float = wgpu::TextureSampleType::Float { filterable: true };
        // The world's colour is floats: an integer colortex0 (`RGBA32UI`...) gets only what the
        // pack writes, and is cleared in a pass of its own.
        let world_color = holds_floats(formats[0]);
        if !world_color {
            other_clears.push(0);
        }
        let mut world_target = world_color.then(|| target(formats[0])).flatten();
        if rgb & 1 != 0
            && let Some(t) = &mut world_target
        {
            t.write_mask = wgpu::ColorWrites::COLOR;
        }
        let blit_targets = std::iter::once(world_target);
        // Cleared by the pass's load operation; the shader writes nothing there.
        let blit_targets: Vec<_> = blit_targets
            .chain(cleared.iter().map(|&b| {
                Some(wgpu::ColorTargetState {
                    format: formats[b],
                    blend: None,
                    write_mask: wgpu::ColorWrites::empty(),
                })
            }))
            .collect();
        let blit = (world_color || blit_depth || !cleared.is_empty()).then(|| {
            helper(
                device,
                "vs_full",
                if blit_depth {
                    "fs_blit"
                } else {
                    "fs_blit_color"
                },
                &[
                    texture_entry(0, float),
                    texture_entry(1, wgpu::TextureSampleType::Float { filterable: false }),
                ],
                &blit_targets,
                // GL's window depth, written for depthtex0 and the terrain's depth test.
                blit_depth.then_some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
            )
        });
        let export_depth = blit_depth.then(|| {
            helper(
                device,
                "vs_full",
                "fs_export_depth",
                &[texture_entry(
                    1,
                    wgpu::TextureSampleType::Float { filterable: false },
                )],
                &[],
                Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
            )
        });
        let copy = helper(
            device,
            "vs_uv",
            "fs_copy",
            &[
                texture_entry(0, float),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
            &[target(screen)],
            None,
        );
        let upscale = helper(
            device,
            "vs_screen",
            "fs_copy",
            &[
                texture_entry(0, float),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
            &[target(screen)],
            None,
        );
        let filterable = |b: usize| {
            formats[b].sample_type(None, Some(device.features()))
                == Some(wgpu::TextureSampleType::Float { filterable: true })
        };
        let asked_all = passes.iter().fold(0u16, |m, p| m | p.mipmaps);
        let filterable_asked = (0..BUFFERS)
            .filter(|&b| asked_all & 1 << b != 0 && filterable(b))
            .fold(0u16, |m, b| m | 1 << b);
        if asked_all & !filterable_asked != 0 {
            notes.push(format!(
                "mipmaps of unfilterable buffers are not generated (buffers {:#b})",
                asked_all & !filterable_asked
            ));
        }
        let opaque_mip_reads = sky
            .iter()
            .flat_map(|s| s.basic.iter().chain(&s.textured))
            .chain(&terrain)
            .chain(&terrain_cutout)
            .chain(entities.iter().flat_map(|e| {
                e.passes
                    .iter()
                    .zip(e.late)
                    .filter(|&(_, late)| !late)
                    .filter_map(|(p, _)| p.as_ref())
            }))
            .chain(&clouds)
            .chain(&lines)
            .chain(hand.iter().map(|h| &h.0))
            .chain(
                mod_passes
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.slot,
                            horizon_shaders::ModPassSlot::AfterSky
                                | horizon_shaders::ModPassSlot::AfterOpaqueGbuffers
                        )
                    })
                    .map(|m| &m.pass),
            )
            .flat_map(|p| std::iter::once(p).chain(&p.compute))
            .fold(0u16, |m, p| m | p.mip_reads);
        let translucent_mip_reads = water
            .iter()
            .chain(weather.iter().take(1).flatten())
            .chain(entities.iter().flat_map(|e| {
                e.passes
                    .iter()
                    .zip(e.late)
                    .filter(|&(_, late)| late)
                    .filter_map(|(p, _)| p.as_ref())
            }))
            .chain(&hand_water)
            .chain(
                mod_passes
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.slot,
                            horizon_shaders::ModPassSlot::AfterTranslucentGbuffers
                                | horizon_shaders::ModPassSlot::AfterWeather
                        )
                    })
                    .map(|m| &m.pass),
            )
            .flat_map(|p| std::iter::once(p).chain(&p.compute))
            .fold(0u16, |m, p| m | p.mip_reads);
        let deferred_pre = mask(&post.deferred_pre);
        let composite_pre = mask(&post.composite_pre);
        let unwritten_flips = deferred_pre
            | composite_pre
            | passes.iter().fold(0u16, |m, p| m | (p.flip & !p.written));
        let mut passes = passes;
        prune_dead_mipmaps(
            &mut passes,
            opaque_mip_reads,
            translucent_mip_reads,
            unwritten_flips,
            &sizes,
        );
        let asked = passes.iter().fold(0u16, |m, p| m | p.mipmaps);
        let mipped = (0..BUFFERS)
            .filter(|&b| asked & 1 << b != 0 && filterable(b))
            .fold(0u16, |m, b| m | 1 << b);
        let mut down = HashMap::new();
        if mipped != 0 {
            let down_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Shader pack helpers"),
                source: wgpu::ShaderSource::Wgsl(include_str!("pack_post.wgsl").into()),
            });
            for b in (0..BUFFERS).filter(|b| mipped & 1 << b != 0) {
                down.entry(formats[b])
                    .or_insert_with(|| down_pipelines(device, &down_module, formats[b]));
            }
        }
        let white = [255u8; 4];
        let black = [0u8; 4];
        let flat_normal = [128u8, 128, 255, 255];
        let jobs = (pack.jobs.as_ref())
            .map(std::cell::RefCell::take)
            .unwrap_or_default();
        // Earlier passes may change indirect arguments without changing the light/camera
        // cache key. Keep those shadowcomp dispatches live; direct-only packs retain caching.
        let shadow_cache_eligible = !mod_passes
            .iter()
            .any(|m| m.slot == horizon_shaders::ModPassSlot::Shadow)
            && !shadow_comp.iter().any(|pass| {
                std::iter::once(pass).chain(&pass.compute).any(|p| {
                    matches!(
                        p.pipeline,
                        Pipeline::Compute {
                            indirect: Some(_),
                            ..
                        }
                    )
                })
            });
        let shared_terrain_label = match (&terrain, &terrain_cutout) {
            (Some(solid), Some(cutout)) => Some(if solid.name == cutout.name {
                solid.name.clone()
            } else {
                format!("{}+{}", solid.name, cutout.name)
            }),
            _ => None,
        };
        let shared_shadow_terrain_label = match (&shadow_terrain, &shadow_terrain_cutout) {
            (Some(solid), Some(cutout)) => Some(if solid.name == cutout.name {
                solid.name.clone()
            } else {
                format!("{}+{}", solid.name, cutout.name)
            }),
            _ => None,
        };
        // Three-channel RGB buffers keep alpha = 1 via `ColorWrites::COLOR`, so a full-screen
        // overwrite clears them with `Color::BLACK` (alpha = 1) instead of loading DRAM tiles,
        // unless a storage image (`colorimgN`) can write arbitrary alpha into an RGBA-backed texture.
        let rgb_storage = rgb & storage;
        if rgb_storage != 0 {
            for pass in &mut passes {
                for &(location, buffer) in &pass.writes {
                    if location < 32
                        && rgb_storage & 1 << buffer != 0
                        && formats[buffer] != wgpu::TextureFormat::Rg11b10Ufloat
                    {
                        pass.overwrite_locations &= !(1u32 << location);
                    }
                }
            }
        }
        let doubled = doubled.get() & used.get();
        let history = (1..BUFFERS)
            .filter(|&b| clears[b].is_none())
            .fold(0u16, |m, b| m | 1 << b)
            & doubled;
        let history_copies = history_copies(
            &passes,
            &sizes,
            history,
            geometry_or_compute | storage | copied | unwritten_flips,
        );
        let built = Self {
            notes,
            setup_pending: true,
            passes,
            terrain,
            terrain_cutout,
            shared_terrain_label,
            water,
            sky,
            entities,
            clouds,
            cloud_draw: None,
            lines,
            line_draw: None,
            hides_clouds,
            hides_sky,
            hides_celestial,
            sky_visibility: post.sky_visibility,
            sky_clear,
            weather,
            weather_draw: None,
            weather_generation: 0,
            hand,
            hand_water,
            mod_passes,
            colortex0_blendable: holds_floats(formats[0])
                && formats[0]
                    .guaranteed_format_features(features)
                    .flags
                    .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
                && !pack.unblendable.contains(&formats[0]),
            bound_mod_slots,
            aux_depth_sampled,
            mod_uniform_store,
            mod_draw_scratch: Vec::new(),
            export_depth,
            export_depth_group: None,
            depth1,
            depth2,
            water_mask,
            water_mask_dirty: true,
            shadow_targets,
            shadow_terrain,
            shadow_terrain_cutout,
            shared_shadow_terrain_label,
            portal_rect: [0.0; 4],
            portal_texture: None,
            shadow_water,
            shadow_comp,
            mipped,
            mips_valid: 0,
            down,
            draws,
            attribute_ids: None,
            block_ids,
            page_groups: HashMap::new(),
            gui_size: world.gui_size,
            timing: None,
            #[cfg(test)]
            recorded_solid_terrain_passes: Vec::new(),
            #[cfg(test)]
            recorded_shadow_terrain_passes: Vec::new(),
            #[cfg(test)]
            recorded_history_copies: 0,
            #[cfg(test)]
            recorded_post_loads: Vec::new(),
            #[cfg(test)]
            recorded_mipmaps: Vec::new(),
            center_depth: None,
            export_depth_since: None,
            custom,
            atlas: world.atlas.as_ref().map(|a| a.0.clone()),
            material_maps: world.material_maps,
            paged_maps: [None, None],
            lightmap: world.lightmap,
            deferred_pre: mask(&post.deferred_pre),
            composite_pre: mask(&post.composite_pre),
            formats,
            clears,
            rgb,
            rgb_unset: true,
            used: used.get(),
            doubled,
            history_copies,
            storage,
            copied,
            sizes,
            blit_depth,
            blit_clears: cleared,
            other_clears,
            blit_group: None,
            main: 0,
            targets: None,
            noise: pack_textures::noise(&textures)
                .cloned()
                .unwrap_or_else(|| noise(device, queue, noise_size)),
            dummy: texture(device, queue, "Shader pack stand-in", 1, &white),
            dummy_black: texture(device, queue, "Shader pack black stand-in", 1, &black),
            dummy_normal: texture(
                device,
                queue,
                "Shader pack normal stand-in",
                1,
                &flat_normal,
            ),
            images: {
                let mut images = images;
                for (k, image) in images.iter_mut().enumerate() {
                    image.copied = image_copied & 1 << k != 0;
                    image.snapshotted = snapshotted & 1 << k != 0;
                }
                images
            },
            buffers,
            indices,
            geometry_indices: GeometryIndicesCache::default(),
            shadow_culling: post.shadow_culling,
            gpu,
            zeros: None,
            stand_ins,
            dump: pack_images::Dump::new(),
            dummy_3d: device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Shader pack 3D stand-in"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default()),
            dummy_1d: device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Shader pack 1D stand-in"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D1,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default()),
            textures,
            shadow: (
                super::pack_shadow::stand_in(device),
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("Shader pack shadow"),
                    compare: Some(wgpu::CompareFunction::LessEqual),
                    ..Default::default()
                }),
            ),
            shadow_cleared: false,
            linear: sampler(
                device,
                wgpu::FilterMode::Linear,
                wgpu::AddressMode::ClampToEdge,
            ),
            nearest: sampler(
                device,
                wgpu::FilterMode::Nearest,
                wgpu::AddressMode::ClampToEdge,
            ),
            repeat: sampler(device, wgpu::FilterMode::Linear, wgpu::AddressMode::Repeat),
            nearest_repeat: sampler(device, wgpu::FilterMode::Nearest, wgpu::AddressMode::Repeat),
            atlas_sampler: device.create_sampler(&atlas_sampler_descriptor()),
            buffer_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Shader pack buffers"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
            blit,
            copy,
            upscale,
            final_target: None,
            given_up: 0,
            unchecked: (0, false),
            screen,
            uniforms: {
                let mut u = FrameUniforms::default();
                u.atlas = world.atlas.map_or([0; 2], |a| a.1);
                u.shadow = shadow_config;
                u.half_lives = half_lives;
                u
            },
            shadow_cache: Default::default(),
            shadow_cache_eligible,
            shadow_lods_hash: 0,
        };
        Ok((built, jobs))
    }

    /// `Renderer::finish_sequence_frame`: the centre depth the finished frame copied.
    pub fn take_center_depth(&mut self, device: &wgpu::Device) -> Result<(), String> {
        self.center_depth
            .as_mut()
            .ok_or("the shader pack copied no centre depth")?
            .take_completed(device)
            .map(|_| ())
    }

    /// Forgets what the pack kept from earlier frames, so the next frame draws as a freshly
    /// loaded pack's first: buffers, images, storage buffers and shadow maps start over (made
    /// again at their sizes when next drawn), the frame uniforms' history, the custom uniforms
    /// and the centre depth too. Compiled programs and the pack's textures stay.
    pub fn reset_history(&mut self, device: &wgpu::Device) {
        self.uniforms.reset_history();
        self.mod_uniform_store.reset_history();
        // A parsed pack's custom uniforms start at tick 0's seed, before any frame of the world.
        self.custom.restart_at(0);
        self.custom.forget_world();
        self.center_depth = None;
        self.export_depth_since = None;
        self.targets = None;
        self.main = 0;
        #[cfg(test)]
        self.recorded_post_loads.clear();
        #[cfg(test)]
        self.recorded_mipmaps.clear();
        self.mips_valid = 0;
        self.rgb_unset = true;
        self.final_target = None;
        self.blit_group = None;
        self.export_depth_group = None;
        self.page_groups.clear();
        for image in &mut self.images {
            image.reset_history();
        }
        self.buffers.reset_history();
        pack_images::reset_stand_ins(device, &mut self.stand_ins);
        if let Some(shadow) = &mut self.shadow_targets {
            shadow.reset_history(device, &self.uniforms.shadow);
        }
        self.shadow.0 = super::pack_shadow::stand_in(device);
        self.shadow_cleared = false;
        self.shadow_cache = Default::default();
        self.setup_pending = true;
        self.portal_texture = None;
        self.portal_rect = [0.0; 4];
        let sky = self
            .sky
            .iter_mut()
            .flat_map(|s| s.basic.iter_mut().chain(&mut s.textured));
        let entities = self
            .entities
            .iter_mut()
            .flat_map(|e| e.passes.iter_mut().chain(&mut e.shadow).flatten());
        for pass in self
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
            .chain(&mut self.shadow_terrain)
            .chain(&mut self.shadow_terrain_cutout)
            .chain(&mut self.shadow_water)
            .chain(&mut self.shadow_comp)
            .chain(self.mod_passes.iter_mut().map(|m| &mut m.pass))
        {
            pass.reset_history();
        }
    }

    /// Writes `pass`'s uniforms for a target of `out` pixels; its bind group for the buffers'
    /// current mapping. The buffers it both samples and stores to are copied first, and it
    /// samples the copies.
    fn bind(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pass: &mut Pass,
        out: [u32; 2],
    ) -> wgpu::BindGroup {
        pack_images::copy(encoder, &self.images, pass.image_copies);
        if let Some(shadow) = &self.shadow_targets {
            shadow.copy_colors(encoder, shadow_copies(pass));
        }
        for &(_, image) in &pass.images {
            if let Image::StandIn(format, dimension) = image
                && let Some(s) = pack_images::stand_in(&self.stand_ins, format, dimension)
            {
                s.clear(encoder);
            }
        }
        if let Some(targets) = &self.targets {
            for i in (0..BUFFERS).filter(|i| pass.copies & 1 << i != 0) {
                if let (Some(t), Some(copy)) = (&targets.color[i], &targets.scratch[i]) {
                    let side = usize::from(self.main & 1 << i != 0);
                    encoder.copy_texture_to_texture(
                        t[side].texture().as_image_copy(),
                        copy.texture().as_image_copy(),
                        t[side].texture().size(),
                    );
                }
            }
        }
        let fog = self.uniforms.fog();
        // Our block members first (`hz_target`, `hz_fog_color`, `hz_fog`, `hz_depth_linear`),
        // then the pack's.
        let ours = [
            [
                out[0] as f32,
                out[1] as f32,
                1.0 / out[0] as f32,
                1.0 / out[1] as f32,
            ],
            fog[0].to_array(),
            fog[1].to_array(),
            pass.depth_linear,
        ];
        let head: &[u8] = bytemuck::cast_slice(&ours);
        let n = head.len().min(pass.block.len());
        pass.block[..n].copy_from_slice(&head[..n]);
        // `atlasSize` is the size of the texture bound to `texture`: the pass's own texture when
        // it overrides the block atlas (the shared HUD atlas for entities, the hand and sky
        // sprites; a cropped sprite for weather or End portals), else the block atlas.
        let bound_atlas = pass
            .atlas
            .as_ref()
            .map(|view| [view.texture().width(), view.texture().height()]);
        for (index, ty, offset) in &pass.uniforms {
            let Some((i, v)) = index.and_then(|i| Some((i, self.uniforms.values.get(i)?))) else {
                continue;
            };
            let name = pack_uniforms::NAMES.get(i).copied();
            let atlas;
            let v = if name == Some("atlasSize") {
                atlas = self.uniforms.atlas_size(bound_atlas);
                &atlas
            } else {
                v
            };
            // A built-in of another type keeps its initial value (0); custom uniforms were
            // checked when the pass was built.
            if name.is_none_or(|name| v.read_as(name, ty)) {
                v.write(ty, &mut pass.block, *offset as usize);
            }
        }
        for (slot_idx, ty, offset) in &pass.mod_uniforms {
            self.mod_uniform_store
                .write(*slot_idx, ty, &mut pass.block, *offset as usize);
        }
        if !pass.block.is_empty() && pass.uploaded_block.changed(&pass.block) {
            queue.write_buffer(&pass.ubo, 0, &pass.block);
        }
        let targets = self.targets.as_ref().expect("resized");
        let shadow = self.shadow_targets.as_ref();
        let shadow_main = shadow.map_or(0, |s| s.main);
        let shadow_space = pass.group.shadow();
        // A chain is sampled only while it is current: a buffer written since its last chain
        // reads its first level, never stale levels (6.1.7). The shadow buffers have none.
        let (main, current) = if shadow_space {
            (shadow_main, 0)
        } else {
            (self.main, self.mips_valid & self.mipped & pass.reads)
        };
        let key = u64::from(main & pass.reads)
            | u64::from(current) << 16
            | u64::from(shadow_main & pass.shadow_reads) << 32;
        let shadow_copied = shadow_copies(pass);
        let group = pass.groups.entry(key).or_insert_with(|| {
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: 0,
                resource: pass.ubo.as_entire_binding(),
            }];
            for s in &pass.samplers {
                let shadow_color = |i: usize, side: usize| {
                    shadow.and_then(|t| t.color[i].as_ref()).map(|c| &c[side])
                };
                let texture = match s.source {
                    Source::Color(i) if shadow_space => {
                        if shadow_copied & 1 << i != 0 {
                            shadow
                                .and_then(|t| t.scratch[i].as_ref())
                                .unwrap_or(&self.dummy)
                        } else {
                            shadow_color(i, usize::from(key & 1 << i != 0)).unwrap_or(&self.dummy)
                        }
                    }
                    Source::ShadowColor(i) => {
                        if shadow_copied & 1 << i != 0 {
                            shadow
                                .and_then(|t| t.scratch[i].as_ref())
                                .unwrap_or(&self.dummy)
                        } else {
                            shadow_color(i, usize::from(key & 1 << (32 + i) != 0))
                                .unwrap_or(&self.dummy)
                        }
                    }
                    Source::ShadowDepth(i, _) => match shadow {
                        Some(t) => match (i, &t.depth1) {
                            (1, Some(d)) => &d.1,
                            _ => &t.depth.1,
                        },
                        None => &self.shadow.0,
                    },
                    Source::Color(i) if pass.copies & 1 << i != 0 => {
                        targets.scratch[i].as_ref().unwrap_or(&self.dummy)
                    }
                    Source::Color(i) => {
                        let side = usize::from(key & 1 << i != 0);
                        match (&targets.mips[i], &targets.color[i]) {
                            (Some(m), _) if current & 1 << i != 0 => &m[side].all,
                            (_, Some(t)) => &t[side],
                            (_, None) => &self.dummy,
                        }
                    }
                    Source::Depth => &targets.depth,
                    Source::WaterMask => targets.water_mask.as_ref().map_or(&self.dummy, |m| &m.1),
                    Source::ModDepth(idx) => targets
                        .mod_depths
                        .get(idx)
                        .and_then(Option::as_ref)
                        .map_or(&self.dummy, |(_, view)| view),
                    // Before translucent terrain the two are the same.
                    Source::Depth1 => match &targets.depth1 {
                        Some(d)
                            if matches!(
                                pass.group,
                                Group::Deferred
                                    | Group::Composite
                                    | Group::Final
                                    | Group::Translucent
                            ) =>
                        {
                            &d.1
                        }
                        _ => &targets.depth,
                    },
                    Source::Depth2 => match &targets.depth2 {
                        Some(d)
                            if matches!(
                                pass.group,
                                Group::Deferred
                                    | Group::Composite
                                    | Group::Final
                                    | Group::Translucent
                            ) =>
                        {
                            &d.1
                        }
                        _ => match &targets.depth1 {
                            Some(d)
                                if matches!(
                                    pass.group,
                                    Group::Deferred
                                        | Group::Composite
                                        | Group::Final
                                        | Group::Translucent
                                ) =>
                            {
                                &d.1
                            }
                            _ => &targets.depth,
                        },
                    },
                    Source::Noise => &self.noise,
                    Source::Dummy if s.dimension == wgpu::TextureViewDimension::D3 => {
                        &self.dummy_3d
                    }
                    Source::Dummy if s.dimension == wgpu::TextureViewDimension::D1 => {
                        &self.dummy_1d
                    }
                    Source::Normals if pass.paged => {
                        self.paged_maps[0].as_ref().unwrap_or(&self.dummy_normal)
                    }
                    Source::Specular if pass.paged => {
                        self.paged_maps[1].as_ref().unwrap_or(&self.dummy_black)
                    }
                    Source::Normals => self
                        .material_maps
                        .as_ref()
                        .filter(|_| pass.material_maps)
                        .map_or(&self.dummy_normal, |maps| &maps[0]),
                    Source::Specular => self
                        .material_maps
                        .as_ref()
                        .filter(|_| pass.material_maps)
                        .map_or(&self.dummy_black, |maps| &maps[1]),
                    Source::Dummy => &self.dummy,
                    Source::Image(k) if pass.image_copies & 1 << k != 0 => {
                        self.images[k].copy.as_ref().unwrap_or(&self.dummy)
                    }
                    Source::Image(k) => self.images[k].view.as_ref().unwrap_or(&self.dummy),
                    Source::Custom { index, .. } => match &self.textures[index].image {
                        pack_textures::Image::View(v) => v,
                        _ => &self.dummy,
                    },
                    Source::Shadow => &self.shadow.0,
                    Source::Atlas => pass
                        .atlas
                        .as_ref()
                        .or(self.atlas.as_ref())
                        .unwrap_or(&self.dummy),
                    Source::Lightmap => &self.lightmap,
                };
                let sampler = match SamplerKind::of(s.source, s.filtering) {
                    SamplerKind::Linear => &self.linear,
                    SamplerKind::Nearest => &self.nearest,
                    SamplerKind::Repeat => &self.repeat,
                    SamplerKind::NearestRepeat => &self.nearest_repeat,
                    SamplerKind::Atlas => &self.atlas_sampler,
                    SamplerKind::Buffer => &self.buffer_sampler,
                    SamplerKind::Comparison => shadow.map_or(&self.shadow.1, |t| &t.comparison),
                };
                entries.push(wgpu::BindGroupEntry {
                    binding: s.binding,
                    resource: wgpu::BindingResource::TextureView(texture),
                });
                if s.sampler == s.binding + 1 {
                    entries.push(wgpu::BindGroupEntry {
                        binding: s.sampler,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    });
                }
            }
            // An image is the side its buffer's sampler reads.
            for &(binding, image) in &pass.images {
                let view = match image {
                    Image::Color(i) => {
                        let side = usize::from(key & 1 << i != 0);
                        targets.color[i].as_ref().map_or(&self.dummy, |t| &t[side])
                    }
                    Image::Shadow(i) => shadow
                        .and_then(|t| t.color(i, false))
                        .unwrap_or(&self.dummy),
                    Image::ShadowBefore(i) => shadow
                        .and_then(|t| t.scratch[i].as_ref())
                        .unwrap_or(&self.dummy),
                    Image::Custom(k) => self.images[k].view.as_ref().unwrap_or(&self.dummy),
                    Image::ColorBefore(i) => targets.scratch[i].as_ref().unwrap_or(&self.dummy),
                    Image::CustomBefore(k) => self.images[k].before.as_ref().unwrap_or(&self.dummy),
                    Image::StandIn(format, dimension) => {
                        pack_images::stand_in(&self.stand_ins, format, dimension)
                            .map_or(&self.dummy, |s| &s.view)
                    }
                };
                entries.push(wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&pass.name),
                layout: &pass.layout,
                entries: &entries,
            })
        });
        group.clone()
    }

    /// Dispatches compute pass `pass` over a target of `size`.
    fn dispatch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pass: &mut Pass,
        size: [u32; 2],
    ) {
        let Pipeline::Compute {
            pipeline,
            groups,
            render,
            local,
            indirect,
        } = &pass.pipeline
        else {
            return;
        };
        let pipeline = pipeline.get().expect("compiled with its pack");
        let groups = groups.unwrap_or_else(|| {
            let n = |k: usize| (size[k] as f32 * render[k] / local[k] as f32).ceil() as u32;
            [n(0), n(1), 1]
        });
        let (pipeline, groups) = (pipeline.clone(), groups);
        // wgpu panics on a dispatch over its limit. The translator reshapes a large
        // `workGroups`; a `workGroupsRender` that large is not run.
        let most = device.limits().max_compute_workgroups_per_dimension;
        if indirect.is_none() && groups.iter().any(|&n| n > most) {
            log::warn!(
                "shader pack: {}: {groups:?} work groups is over {most} per dimension; not run",
                pass.name
            );
            return;
        }
        if let Some(indirect) = indirect {
            let request = indirect.request;
            let Some(source) = self.buffers.indirect_source(request.buffer, request.offset) else {
                log::warn!(
                    "shader pack: {}: indirect argument range is outside buffer {}; not run",
                    pass.name,
                    request.buffer
                );
                return;
            };
            indirect.prepare(encoder, source);
        }
        for image in (0..self.images.len()).filter(|k| pass.snapshots & 1 << k != 0) {
            pack_images::snapshot(encoder, &self.images[image]);
        }
        let group = self.bind(device, queue, encoder, pass, size);
        let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(&pass.name),
            timestamp_writes: self
                .timing
                .as_mut()
                .and_then(|t| t.compute_writes(&format!("{} (compute)", pass.name))),
        });
        cp.set_pipeline(&pipeline);
        cp.set_bind_group(0, &group, &[]);
        if pass.buffers
            && let Some(g) = &self.buffers.group
        {
            cp.set_bind_group(4, g, &[]);
        }
        if let Pipeline::Compute {
            indirect: Some(indirect),
            ..
        } = &pass.pipeline
        {
            cp.dispatch_workgroups_indirect(&indirect.arguments, 0);
        } else {
            cp.dispatch_workgroups(groups[0], groups[1], groups[2]);
        }
        drop(cp);
        self.mips_valid &= !pass.written;
    }

    /// A render pass into the buffers `pass` writes, in place, tested against the world's depth.
    fn begin<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        pass: &Pass,
    ) -> wgpu::RenderPass<'e> {
        self.begin_with(encoder, pass, false, None)
    }

    /// `begin`, or with `water_mask` into the water patches' depth instead of the frame's.
    fn begin_with<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        pass: &Pass,
        water_mask: bool,
        aux_depth: Option<usize>,
    ) -> wgpu::RenderPass<'e> {
        self.begin_labelled(encoder, pass, &pass.name, water_mask, aux_depth)
    }

    fn begin_labelled<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        pass: &Pass,
        label: &str,
        water_mask: bool,
        aux_depth: Option<usize>,
    ) -> wgpu::RenderPass<'e> {
        let targets = self.targets.as_ref().expect("resized");
        let load = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        };
        // The shadow pass draws into the shadow buffers and the shadow map, the frame's first
        // one clearing them.
        let (depth_ops, shadow_ops) = match &mut self.shadow_targets {
            Some(s) if pass.group.shadow() => s.clear_ops(pass.writes.iter().map(|w| w.1)),
            _ => (super::pack_shadow::load(), [load; SHADOW_COLORS]),
        };
        let shadow = self.shadow_targets.as_ref().filter(|_| pass.group.shadow());
        let mut attachments: SmallVec<[Option<wgpu::RenderPassColorAttachment>; BUFFERS]> =
            SmallVec::new();
        for &(location, buffer) in &pass.writes {
            let l = location as usize;
            if attachments.len() <= l {
                attachments.resize(l + 1, None);
            }
            attachments[l] = match shadow {
                Some(s) => s
                    .color(buffer, false)
                    .and_then(|v| attach(v, shadow_ops.get(buffer).copied().unwrap_or(load))),
                None => targets.color[buffer]
                    .as_ref()
                    .and_then(|t| attach(&t[usize::from(self.main & 1 << buffer != 0)], load)),
            };
        }
        let timestamp_writes = self.timing.as_mut().and_then(|t| t.writes(label));
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &attachments,
            timestamp_writes,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: match &targets.water_mask {
                    Some((_, view)) if water_mask => view,
                    _ => match aux_depth {
                        Some(idx) => {
                            &targets.mod_depths[idx]
                                .as_ref()
                                .expect("allocated mod attachment")
                                .1
                        }
                        None => shadow.map_or(&targets.depth, |s| &s.depth.1),
                    },
                },
                depth_ops: Some(depth_ops),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// A depth-only render pass into the frame's depth buffer (loading existing world/sky depth),
    /// for a kill-sliced terrain depth pre-pass (`Pass::depth_prepass`).
    fn begin_depth_only<'e>(
        &mut self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
    ) -> wgpu::RenderPass<'e> {
        let targets = self.targets.as_ref().expect("resized");
        let timestamp_writes = self.timing.as_mut().and_then(|t| t.writes(label));
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            timestamp_writes,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(super::pack_shadow::load()),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// Terrain (or, `translucent`, translucent terrain) with the pack's program; `draw` issues
    /// the game's draws. Solid terrain in two parts draws the opaque part first, sharing one
    /// render pass whenever attachments match without a read-after-write or storage hazard so
    /// tiled GPUs keep colour and depth on-chip between them.
    fn draw_terrain(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        list: TerrainList,
        draw: &mut TerrainDraw<'_>,
    ) {
        #[cfg(test)]
        if list == TerrainList::Solid {
            self.recorded_solid_terrain_passes.clear();
        } else if list == TerrainList::ShadowSolid {
            self.recorded_shadow_terrain_passes.clear();
        }
        if list == TerrainList::Solid && self.split_terrain() {
            if let (Some(solid), Some(cutout)) = (&self.terrain, &self.terrain_cutout)
                && can_share_terrain_pass(solid, cutout)
            {
                let mut solid = self.terrain.take().expect("checked");
                let mut cutout = self.terrain_cutout.take().expect("checked");
                let solid_group = self.bind(device, queue, encoder, &mut solid, size);
                let cutout_group = self.bind(device, queue, encoder, &mut cutout, size);
                let shared_label = self.shared_terrain_label.take();
                let label = shared_label.as_deref().unwrap_or(solid.name.as_str());
                let stages: SmallVec<[(&wgpu::RenderPipeline, &wgpu::RenderPipeline, bool); 2]> =
                    match (
                        solid.depth_prepass_pipelines(),
                        cutout.depth_prepass_pipelines(),
                    ) {
                        (Some((sp, ss)), Some((cp, cs))) => {
                            smallvec::smallvec![(sp, cp, true), (ss, cs, false)]
                        }
                        _ => smallvec::smallvec![(solid.render(), cutout.render(), false)],
                    };
                for (solid_pso, cutout_pso, depth_only) in stages {
                    let mut rp = if depth_only {
                        self.begin_depth_only(encoder, label)
                    } else {
                        #[cfg(test)]
                        self.recorded_solid_terrain_passes.push(label.to_owned());
                        self.begin_labelled(encoder, &solid, label, false, None)
                    };
                    self.encode_terrain_pass(
                        &mut rp,
                        &solid,
                        solid_pso,
                        &solid_group,
                        TerrainList::SolidOpaque,
                        draw,
                    );
                    self.encode_terrain_pass(
                        &mut rp,
                        &cutout,
                        cutout_pso,
                        &cutout_group,
                        TerrainList::SolidCutout,
                        draw,
                    );
                }
                self.shared_terrain_label = shared_label;
                self.mips_valid &= !(solid.written | cutout.written);
                self.terrain = Some(solid);
                self.terrain_cutout = Some(cutout);
                return;
            }
            for part in [TerrainList::SolidOpaque, TerrainList::SolidCutout] {
                self.draw_terrain_part(device, queue, encoder, size, part, draw);
            }
        } else if list == TerrainList::ShadowSolid && self.split_shadow_terrain() {
            if let (Some(solid), Some(cutout)) = (&self.shadow_terrain, &self.shadow_terrain_cutout)
                && can_share_terrain_pass(solid, cutout)
            {
                let mut solid = self.shadow_terrain.take().expect("checked");
                let mut cutout = self.shadow_terrain_cutout.take().expect("checked");
                let solid_group = self.bind(device, queue, encoder, &mut solid, size);
                let cutout_group = self.bind(device, queue, encoder, &mut cutout, size);
                let shared_label = self.shared_shadow_terrain_label.take();
                let label = shared_label.as_deref().unwrap_or(solid.name.as_str());
                {
                    let mut rp = self.begin_labelled(encoder, &solid, label, false, None);
                    #[cfg(test)]
                    self.recorded_shadow_terrain_passes.push(label.to_owned());
                    self.encode_terrain_pass(
                        &mut rp,
                        &solid,
                        solid.render(),
                        &solid_group,
                        TerrainList::ShadowSolidOpaque,
                        draw,
                    );
                    self.encode_terrain_pass(
                        &mut rp,
                        &cutout,
                        cutout.render(),
                        &cutout_group,
                        TerrainList::ShadowSolidCutout,
                        draw,
                    );
                }
                self.shared_shadow_terrain_label = shared_label;
                self.shadow_terrain = Some(solid);
                self.shadow_terrain_cutout = Some(cutout);
                return;
            }
            for part in [
                TerrainList::ShadowSolidOpaque,
                TerrainList::ShadowSolidCutout,
            ] {
                self.draw_terrain_part(device, queue, encoder, size, part, draw);
            }
        } else {
            self.draw_terrain_part(device, queue, encoder, size, list, draw);
        }
    }

    /// Whether solid terrain draws in two parts, each with a program of its own that leaves out
    /// the other part's quads: the game then gives each part's program only that part's draws
    /// (`TerrainList::SolidOpaque`, `TerrainList::SolidCutout`), instead of every solid draw to
    /// both.
    pub fn split_terrain(&self) -> bool {
        self.terrain_cutout.is_some()
    }

    /// Whether solid shadow terrain draws in two parts (`TerrainList::ShadowSolidOpaque`,
    /// `TerrainList::ShadowSolidCutout`).
    pub fn split_shadow_terrain(&self) -> bool {
        self.shadow_terrain_cutout.is_some()
    }

    /// The pass that draws `list`.
    fn terrain_slot(&mut self, list: TerrainList) -> &mut Option<Pass> {
        match list {
            TerrainList::Solid | TerrainList::SolidOpaque => &mut self.terrain,
            TerrainList::SolidCutout => &mut self.terrain_cutout,
            TerrainList::Translucent => &mut self.water,
            TerrainList::ShadowSolid | TerrainList::ShadowSolidOpaque => &mut self.shadow_terrain,
            TerrainList::ShadowSolidCutout => &mut self.shadow_terrain_cutout,
            TerrainList::ShadowTranslucent => &mut self.shadow_water,
        }
    }

    fn encode_terrain_pass<'a>(
        &mut self,
        rp: &mut wgpu::RenderPass<'a>,
        pass: &'a Pass,
        pipeline: &'a wgpu::RenderPipeline,
        group: &'a wgpu::BindGroup,
        list: TerrainList,
        draw: &mut TerrainDraw<'_>,
    ) {
        rp.set_pipeline(pipeline);
        pass.bind_render_groups(rp, group, &self.buffers);
        if pass.draw {
            let stage = if list.translucent() {
                "TERRAIN_TRANSLUCENT"
            } else {
                "TERRAIN_SOLID"
            };
            self.draws.bind(rp, stage);
        }
        let (groups, ids) = (&self.page_groups, pass.ids);
        let page = |rp: &mut wgpu::RenderPass<'_>, page: u32| {
            if let Some((_, _, group)) = groups.get(&page).filter(|_| ids) {
                rp.set_bind_group(3, group, &[]);
            }
        };
        let geometry = self
            .indices
            .as_ref()
            .filter(|_| pass.geometry > 0)
            .map(|indices| (pass.geometry, indices));
        draw(rp, list, &page, geometry, &mut self.geometry_indices);
    }

    fn draw_terrain_part(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        list: TerrainList,
        draw: &mut TerrainDraw<'_>,
    ) {
        let Some(mut pass) = self.terrain_slot(list).take() else {
            return;
        };
        let group = self.bind(device, queue, encoder, &mut pass, size);
        let stages: SmallVec<[(&wgpu::RenderPipeline, bool); 2]> = match (!list.translucent()
            && !pass.group.shadow())
        .then(|| pass.depth_prepass_pipelines())
        .flatten()
        {
            Some((prepass_pso, shaded_pso)) => {
                smallvec::smallvec![(prepass_pso, true), (shaded_pso, false)]
            }
            None => smallvec::smallvec![(pass.render(), false)],
        };
        for (pipeline, depth_only) in stages {
            let mut rp = if depth_only {
                self.begin_depth_only(encoder, &pass.name)
            } else {
                #[cfg(test)]
                if list.solid() {
                    self.recorded_solid_terrain_passes.push(pass.name.clone());
                } else if list.shadow_solid() {
                    self.recorded_shadow_terrain_passes.push(pass.name.clone());
                }
                self.begin(encoder, &pass)
            };
            self.encode_terrain_pass(&mut rp, &pass, pipeline, &group, list, draw);
        }
        if !pass.group.shadow() {
            self.mips_valid &= !pass.written;
        }
        *self.terrain_slot(list) = Some(pass);
    }

    /// Whether the terrain and terrain-cutout passes compiled active depth pre-pass pairs.
    #[cfg(test)]
    pub(super) fn terrain_depth_prepass_active(&self) -> (bool, bool) {
        (
            self.terrain
                .as_ref()
                .is_some_and(|p| p.depth_prepass_pipelines().is_some()),
            self.terrain_cutout
                .as_ref()
                .is_some_and(|p| p.depth_prepass_pipelines().is_some()),
        )
    }

    fn entity_in_phase(program: usize, late: bool, phase: EntityPhase) -> bool {
        use super::pack_entities::{BEAM, TRANSLUCENT};
        // `LevelRenderer.executeClassicTransparency`: translucent entities, then terrain.
        let pre_water = matches!(program, BEAM | TRANSLUCENT);
        match phase {
            EntityPhase::Early => !late,
            EntityPhase::PreWater => late && pre_water,
            EntityPhase::Late => late && !pre_water,
        }
    }

    /// Entities, block entities, translucent entity parts and particles with the pack's
    /// programs, those drawn before deferred (`Early`), between deferred and translucent terrain
    /// (`PreWater`), or after translucent terrain (`Late`): each run `prepare_entities` kept
    /// is one draw with its own `entityId` or `blockEntityId` and `entityColor`.
    fn draw_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        phase: EntityPhase,
    ) {
        let Some(mut entities) = self.entities.take() else {
            return;
        };
        let geometry = &entities.geometry;
        for (program, pass) in entities.passes.iter_mut().enumerate() {
            let Some(pass) = pass
                .as_mut()
                .filter(|_| Self::entity_in_phase(program, entities.late[program], phase))
            else {
                continue;
            };
            let mut draws = geometry
                .draws
                .iter()
                .filter(|d| d.pack && d.program == program && !d.water_mask && !d.no_depth_write)
                .peekable();
            // The beams' glow after their cores, without depth writes: what lies behind it
            // still draws later, and the core keeps its depth (`RenderTypes.beaconBeam`). Banner
            // patterns likewise after the flags (`RenderTypes.bannerPattern`).
            let glows: Vec<_> = (geometry.draws.iter())
                .filter(|d| d.pack && d.program == program && d.no_depth_write)
                .collect();
            let masks: Vec<_> = (geometry.draws.iter())
                .filter(|d| d.pack && d.program == program && d.water_mask)
                .collect();
            if draws.peek().is_none() && glows.is_empty() {
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            let portal_group = self.portal_group(
                device,
                queue,
                encoder,
                pass,
                size,
                geometry
                    .draws
                    .iter()
                    .any(|d| d.pack && d.program == program && d.portal),
            );
            {
                let mut rp = self.begin(encoder, pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.table_group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                let mut on_offset = false;
                let mut on_portal = false;
                for d in draws {
                    if let Some(offset) = &pass.text_offset
                        && d.text_offset != on_offset
                    {
                        rp.set_pipeline(if d.text_offset {
                            offset.get().expect("compiled block text")
                        } else {
                            pass.render()
                        });
                        on_offset = d.text_offset;
                    }
                    if let Some(portal) = &portal_group
                        && d.portal != on_portal
                    {
                        rp.set_bind_group(0, if d.portal { portal } else { &group }, &[]);
                        on_portal = d.portal;
                    }
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                    }
                    rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                }
                if !glows.is_empty() {
                    if on_portal {
                        rp.set_bind_group(0, &group, &[]);
                    }
                    let glow = pass.no_depth_write.as_ref().and_then(|p| p.get());
                    rp.set_pipeline(glow.unwrap_or_else(|| pass.render()));
                    for d in &glows {
                        if pass.draw {
                            rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                        }
                        rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                    }
                }
            }
            // The boats' water patches, depth only, into their own depth: translucent terrain
            // discards what lies behind them, and the frame's depth stays the pack's.
            if let Some(mask) = pass.water_mask.as_ref().and_then(|m| m.get())
                && !masks.is_empty()
                && self
                    .targets
                    .as_ref()
                    .is_some_and(|t| t.water_mask.is_some())
            {
                let mut rp = self.begin_with(encoder, pass, true, None);
                rp.set_pipeline(mask);
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.table_group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                for d in &masks {
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                    }
                    rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                }
                drop(rp);
                self.water_mask_dirty = true;
            }
            self.mips_valid &= !pass.written;
        }
        self.entities = Some(entities);
    }

    /// End portal faces bind `end_portal.png` as the atlas, a texture of its own, so packs that
    /// wrap it with their own coordinates sample the portal sprite only. `None` when no portal
    /// face draws in this pass.
    fn portal_group(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pass: &mut Pass,
        size: [u32; 2],
        wanted: bool,
    ) -> Option<wgpu::BindGroup> {
        let atlas = pass.atlas.clone().or_else(|| self.atlas.clone())?;
        if !wanted || self.portal_rect[2] <= 0.0 {
            return None;
        }
        if self
            .portal_texture
            .as_ref()
            .is_none_or(|(rect, _)| *rect != self.portal_rect)
        {
            let view = super::pack_weather::copy_sprite(
                device,
                encoder,
                atlas.texture(),
                self.portal_rect,
            );
            self.portal_texture = Some((self.portal_rect, view));
            pass.portal_groups.clear();
        }
        // `bind` caches groups by a key without the atlas and uploads uniforms into `pass.ubo`:
        // portal groups keep a cache and UBO of their own, swapped in with the texture so entity
        // draws in the same render pass keep the shared atlas's `atlasSize`.
        let view = self.portal_texture.as_ref().map(|p| p.1.clone());
        let saved_atlas = std::mem::replace(&mut pass.atlas, view);
        let (portal_ubo, portal_uploaded) = pass.portal_ubo.take().unwrap_or_else(|| {
            (
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&pass.name),
                    size: pass.ubo.size(),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                UploadCache::new(),
            )
        });
        let saved_ubo = std::mem::replace(&mut pass.ubo, portal_ubo);
        let saved_uploaded = std::mem::replace(&mut pass.uploaded_block, portal_uploaded);
        let groups = std::mem::replace(&mut pass.groups, std::mem::take(&mut pass.portal_groups));
        let group = self.bind(device, queue, encoder, pass, size);
        pass.portal_groups = std::mem::replace(&mut pass.groups, groups);
        let portal_uploaded = std::mem::replace(&mut pass.uploaded_block, saved_uploaded);
        let portal_ubo = std::mem::replace(&mut pass.ubo, saved_ubo);
        pass.portal_ubo = Some((portal_ubo, portal_uploaded));
        pass.atlas = saved_atlas;
        Some(group)
    }

    /// Entities and block entities into the shadow map, each run with the per-draw uniforms
    /// of its gbuffers draw (2.4): opaque, so before the `shadowtex1` copy.
    fn draw_shadow_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        let Some(mut entities) = self.entities.take() else {
            return;
        };
        let geometry = &entities.geometry;
        for (program, pass) in entities.shadow.iter_mut().enumerate() {
            let Some(pass) = pass else {
                continue;
            };
            let mut draws = (geometry.draws.iter())
                .filter(|d| d.shadow && super::pack_entities::shadow_program(d.program) == program)
                .peekable();
            if draws.peek().is_none() {
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            let portal_group = self.portal_group(
                device,
                queue,
                encoder,
                pass,
                size,
                (geometry.draws.iter()).any(|d| {
                    d.shadow
                        && super::pack_entities::shadow_program(d.program) == program
                        && d.portal
                }),
            );
            let mut on_portal = false;
            let mut rp = self.begin(encoder, pass);
            rp.set_pipeline(pass.render());
            pass.bind_render_groups(&mut rp, &group, &self.buffers);
            rp.set_bind_group(1, &geometry.table_group, &[]);
            rp.set_vertex_buffer(0, geometry.vertices());
            rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
            for d in draws {
                if let Some(portal) = &portal_group
                    && d.portal != on_portal
                {
                    rp.set_bind_group(0, if d.portal { portal } else { &group }, &[]);
                    on_portal = d.portal;
                }
                if pass.draw {
                    rp.set_bind_group(2, &geometry.group, &[geometry.offset(d.slot)]);
                }
                if pass.geometry > 0 {
                    // A geometry stage reads its vertices itself: corner `c` of the run is
                    // vertex `c` past the run's first quad's six (`geometry_inputs`), one
                    // instance per triangle the stage can emit.
                    let first = d.base / 4 * 6;
                    rp.draw(first..first + d.quads * 6, 0..pass.geometry);
                } else {
                    rp.draw_indexed(0..d.quads * 6, d.base as i32, 0..1);
                }
            }
        }
        self.entities = Some(entities);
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

    /// The sky, when it shows, then terrain, entities and block entities.
    fn draw_opaque(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        frame: &super::Frame,
        terrain: &mut TerrainDraw<'_>,
        mod_primitives: Option<&super::world_primitives::WorldPrimitives>,
    ) {
        let (device, queue) = gpu;
        if super::sky_visible(frame) || super::end_fog_sky(frame) {
            self.draw_sky(device, queue, encoder, size, frame);
        }
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterSky,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::Sky, mod_primitives);
        self.draw_terrain(device, queue, encoder, size, TerrainList::Solid, terrain);
        self.draw_entities(device, queue, encoder, size, EntityPhase::Early);
        self.draw_lines(device, queue, encoder, size);
        self.draw_clouds(device, queue, encoder, size);
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterOpaqueGbuffers,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::OpaqueBlocks, mod_primitives);
        // Only depth2 excludes the opaque first-person hand.
        if let Some(t) = &self.targets
            && let Some((copy, _)) = &t.depth2
        {
            encoder.copy_texture_to_texture(
                t.depth_texture.as_image_copy(),
                copy.as_image_copy(),
                t.depth_texture.size(),
            );
        }
        self.draw_hand(device, queue, encoder, size, frame);
        // Depth1 includes that hand, but still precedes translucent terrain.
        if let Some(t) = &self.targets
            && let Some((copy, _)) = &t.depth1
        {
            encoder.copy_texture_to_texture(
                t.depth_texture.as_image_copy(),
                copy.as_image_copy(),
                t.depth_texture.size(),
            );
        }
    }

    /// The first-person hand and held items, with `gbuffers_hand` at the hand's projection.
    fn draw_hand(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        frame: &super::Frame,
    ) {
        let Some((mut pass, mut geometry)) = self.hand.take() else {
            return;
        };
        // The hand draws through `gbufferModelView`, which holds the nausea spin the world
        // turns with; the hand doesn't (as vanilla's), so its projection takes the spin out.
        let unspin = frame.bob * frame.spin.inverse() * frame.bob.inverse();
        let projection = super::pack_hand::projection(
            frame.hand_fov_degrees,
            size[0] as f32 / size[1].max(1) as f32,
            frame.depth_far,
        ) * unspin;
        geometry.prepare(device, queue, frame.hand, frame.hand_items, projection);
        if geometry.quads > 0 {
            let group = self.bind(device, queue, encoder, &mut pass, size);
            {
                let mut rp = self.begin(encoder, &pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                // The arm and each held item: their own `currentRenderedItemId`. Translucent
                // quads wait for `gbuffers_hand_water` when the pack has one.
                let late = self.hand_water.is_some();
                let runs = geometry
                    .runs
                    .iter()
                    .chain(geometry.translucent_runs.iter().filter(|_| !late));
                for &(first, quads, offset) in runs {
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.slot_group, &[offset]);
                    }
                    rp.draw_indexed(first * 6..(first + quads) * 6, 0, 0..1);
                }
            }
            self.mips_valid &= !pass.written;
        }
        self.hand = Some((pass, geometry));
    }

    /// The pack's `sunPathRotation` in degrees: how far it turns the sky's bodies' path.
    pub fn sun_path_rotation(&self) -> f32 {
        self.uniforms.shadow.sun_path_rotation
    }

    /// `depthtex0` as the last frame left it: GL's rows and depth (`pack_primitives`).
    pub fn depth_texture(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref().map(|t| &t.depth_texture)
    }

    /// Whether `depthtex0` holds the scene's depth. A pack that draws no geometry and reads
    /// no depth never writes it.
    pub fn writes_depth(&self) -> bool {
        self.blit_depth
    }

    /// Whether the pack draws the first-person hand itself.
    pub fn has_hand(&self) -> bool {
        self.hand.is_some()
    }

    /// The clouds `set_clouds` gave for this frame, with `gbuffers_clouds`.
    fn draw_clouds(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        // The pass stays for later frames when this one has no clouds.
        let Some(clouds) = self.cloud_draw.take() else {
            return;
        };
        let Some(mut pass) = self.clouds.take() else {
            return;
        };
        let group = self.bind(device, queue, encoder, &mut pass, size);
        {
            let mut rp = self.begin(encoder, &pass);
            rp.set_pipeline(pass.render());
            pass.bind_render_groups(&mut rp, &group, &self.buffers);
            rp.set_bind_group(1, &clouds.group, &[]);
            if pass.draw {
                self.draws.bind(&mut rp, "CLOUDS");
            }
            rp.set_vertex_buffer(0, clouds.vertices.slice(..));
            rp.set_index_buffer(clouds.indices.slice(..), wgpu::IndexFormat::Uint32);
            rp.draw_indexed(0..clouds.quads * 6, 0, 0..1);
        }
        self.mips_valid &= !pass.written;
        self.clouds = Some(pass);
    }

    /// The block outline `set_lines` gave for this frame, with the pack's lines program.
    fn draw_lines(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        // The pass stays for later frames when this one has no outline.
        let Some(lines) = self.line_draw.take() else {
            return;
        };
        let Some(mut pass) = self.lines.take() else {
            return;
        };
        let group = self.bind(device, queue, encoder, &mut pass, size);
        {
            let mut rp = self.begin(encoder, &pass);
            rp.set_pipeline(pass.render());
            pass.bind_render_groups(&mut rp, &group, &self.buffers);
            if pass.draw {
                self.draws.bind(&mut rp, "OUTLINE");
            }
            rp.set_vertex_buffer(0, lines.edges.slice(..));
            rp.draw(0..6, 0..lines.count);
        }
        self.mips_valid &= !pass.written;
        self.lines = Some(pass);
    }

    /// Whether the pack draws the block outline itself.
    pub fn has_lines(&self) -> bool {
        self.lines.is_some()
    }

    /// The block outline to draw this frame (`None`: none).
    pub fn set_lines(&mut self, lines: Option<Lines>) {
        self.line_draw = lines.filter(|l| l.count > 0);
    }

    /// Whether the pack draws the clouds itself (or hides them).
    pub fn has_clouds(&self) -> bool {
        self.hides_clouds
    }

    /// The clouds to draw this frame (`None`: none).
    pub fn set_clouds(&mut self, clouds: Option<Clouds>) {
        self.cloud_draw = clouds.filter(|c| c.quads > 0);
    }

    /// Beacon beams and translucent entities (before water depth writes), translucent terrain,
    /// then the remaining late entity parts.
    fn draw_translucent(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
        terrain: &mut TerrainDraw<'_>,
        mod_primitives: Option<&super::world_primitives::WorldPrimitives>,
    ) {
        for step in TRANSLUCENT_STEPS {
            match step {
                TranslucentStep::PreWaterEntities => {
                    self.draw_entities(device, queue, encoder, size, EntityPhase::PreWater);
                }
                TranslucentStep::WaterTerrain => {
                    self.draw_terrain(
                        device,
                        queue,
                        encoder,
                        size,
                        TerrainList::Translucent,
                        terrain,
                    );
                }
                TranslucentStep::LateEntities => {
                    self.draw_entities(device, queue, encoder, size, EntityPhase::Late);
                }
            }
        }
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterTranslucentGbuffers,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::TranslucentBlocks, mod_primitives);
        self.draw_hand_water(device, queue, encoder, size);
        self.draw_weather(device, queue, encoder, size);
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::AfterWeather,
            mod_primitives,
        );
        self.draw_world_boundary(encoder, WorldBoundary::Weather, mod_primitives);
    }

    /// The hand's translucent quads (uploaded by `draw_hand` this frame), with
    /// `gbuffers_hand_water`.
    fn draw_hand_water(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        let Some(mut pass) = self.hand_water.take() else {
            return;
        };
        let hand = self.hand.take();
        if let Some((_, geometry)) = hand
            .as_ref()
            .filter(|(_, g)| g.quads > 0 && !g.translucent_runs.is_empty())
        {
            let group = self.bind(device, queue, encoder, &mut pass, size);
            {
                let mut rp = self.begin(encoder, &pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.set_bind_group(1, &geometry.group, &[]);
                rp.set_vertex_buffer(0, geometry.vertices());
                rp.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                for &(first, quads, offset) in &geometry.translucent_runs {
                    if pass.draw {
                        rp.set_bind_group(2, &geometry.slot_group, &[offset]);
                    }
                    rp.draw_indexed(first * 6..(first + quads) * 6, 0, 0..1);
                }
            }
            self.mips_valid &= !pass.written;
        }
        self.hand = hand;
        self.hand_water = Some(pass);
    }

    /// The rain, then the snow, `set_weather` gave for this frame, with `gbuffers_weather`.
    fn draw_weather(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: [u32; 2],
    ) {
        // The passes stay for later frames when this one has no rain or snow.
        let Some(weather) = self.weather_draw.take() else {
            return;
        };
        let Some(mut passes) = self.weather.take() else {
            return;
        };
        if weather.generation != self.weather_generation {
            self.weather_generation = weather.generation;
            for (pass, sprite) in passes.iter_mut().zip(&weather.sprites) {
                pass.atlas = sprite.clone();
                pass.groups.clear();
            }
        }
        for (pass, quads) in passes.iter_mut().zip(weather.quads.clone()) {
            if quads.is_empty() {
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            {
                let mut rp = self.begin(encoder, pass);
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                if pass.draw {
                    self.draws.bind(&mut rp, "RAIN_SNOW");
                }
                rp.set_vertex_buffer(0, weather.vertices.slice(..));
                rp.set_index_buffer(weather.indices.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(quads.start * 6..quads.end * 6, 0, 0..1);
            }
            self.mips_valid &= !pass.written;
        }
        self.weather = Some(passes);
    }

    /// Whether the pack draws rain and snow itself.
    pub fn has_weather(&self) -> bool {
        self.weather.is_some()
    }

    /// The rain and snow to draw this frame (`None`: none).
    pub fn set_weather(&mut self, weather: Option<Weather>) {
        self.weather_draw = weather;
    }

    /// This frame's far-tile shadow casters (`shadow_lods_hash` on the cache key).
    pub(super) fn set_shadow_lods_hash(&mut self, hash: u64) {
        self.shadow_lods_hash = hash;
    }

    /// Regenerates the mip chain of buffer `b`'s side that programs read.
    fn mipmap(&mut self, encoder: &mut wgpu::CommandEncoder, b: usize, _pass_name: &str) {
        let (Some(targets), Some(down)) = (&self.targets, self.down.get(&self.formats[b])) else {
            return;
        };
        let Some(mips) = &targets.mips[b] else { return };
        #[cfg(test)]
        self.recorded_mipmaps.push((_pass_name.to_owned(), b));
        let side = &mips[usize::from(self.main & 1 << b != 0)];
        // Timed as one pass per buffer (its first level), so the pass timer shows the chains.
        let label = format!("mipmaps colortex{b}");
        let mut first = true;
        for (attachment, group, even) in &side.levels {
            let timestamp_writes = if std::mem::take(&mut first) {
                self.timing.as_mut().and_then(|t| t.writes(&label))
            } else {
                None
            };
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack mipmap"),
                timestamp_writes,
                color_attachments: &[attach(
                    attachment,
                    wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                )],
                ..Default::default()
            });
            rp.set_pipeline(if *even { &down.even } else { &down.odd });
            rp.set_bind_group(0, group, &[]);
            rp.draw(0..3, 0..1);
        }
    }

    /// Whether the buffers `pass` writes have different sizes at the current render size: then
    /// it is skipped, as one whose `size.buffer` sizes never meet is when the pack loads. Only
    /// a pass writing buffers sized relative to the render size and in pixels can.
    fn sizes_differ(&self, pass: &Pass) -> bool {
        let Some(targets) = &self.targets else {
            return false;
        };
        let mut sizes = pass.writes.iter().map(|&(_, b)| targets.sizes[b]);
        let first = sizes.next();
        !pass.group.shadow() && pass.group != Group::Final && sizes.any(|s| Some(s) != first)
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

    /// Fixed pack requirements, independent of this frame's entities and cache key.
    pub(super) fn can_cache_shadows(&self) -> bool {
        self.shadow_cache_eligible && self.images.is_empty() && self.shadow_targets.is_some()
    }

    fn shadow_cache_hit(&self, key: &ShadowCacheKey) -> bool {
        // Entity vertices are interpolated each frame, so their shadows cannot be reused.
        let has_shadow_entities = self
            .entities
            .as_ref()
            .is_some_and(|entities| entities.geometry.draws.iter().any(|draw| draw.shadow));
        // Custom images are cleared each frame before the shadow pass writes them.
        self.can_cache_shadows()
            && !has_shadow_entities
            && self.shadow_cache.key.as_ref() == Some(key)
    }

    /// The shadow pass (2.1, passes 2 and 3): the shadow buffers cleared, then the `shadowcomp`
    /// programs, each drawing into the "alt" side of what it writes and flipping it after.
    fn run_shadow(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        terrain: &mut TerrainDraw<'_>,
        frame: &super::Frame,
        mods: Option<&super::world_primitives::WorldPrimitives>,
    ) {
        // Opt-in only (`horizon-graphics.txt` shadowCache). Off: always redraw, drop any cache.
        if !frame.shadow_cache {
            self.shadow_cache = ShadowCache::default();
            self.draw_shadow_pass(device, queue, encoder, terrain, mods);
            return;
        }

        // Compute the current frame's cache key before borrowing shadow_targets mutably.
        let cache_key = self.compute_shadow_cache_key(frame);

        let cache_hit = self.shadow_cache_hit(&cache_key);
        if cache_hit {
            // The targets still hold this map (and `main`, the A/B side
            // `shadowcomp` left current).
            return;
        }
        self.draw_shadow_pass(device, queue, encoder, terrain, mods);
        self.shadow_cache.key = self.shadow_targets.is_some().then_some(cache_key);
    }

    /// The shadow pass body: terrain, entities, clears, and `shadowcomp`.
    fn draw_shadow_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        terrain: &mut TerrainDraw<'_>,
        mods: Option<&super::world_primitives::WorldPrimitives>,
    ) {
        let Some(t) = &mut self.shadow_targets else {
            return;
        };
        let size = [t.size; 2];
        self.draw_terrain(
            device,
            queue,
            encoder,
            size,
            TerrainList::ShadowSolid,
            terrain,
        );
        self.draw_shadow_entities(device, queue, encoder, size);
        self.draw_mod_slot(
            device,
            queue,
            encoder,
            size,
            horizon_shaders::ModPassSlot::Shadow,
            mods,
        );
        let t = self.shadow_targets.as_mut().expect("shadow pass");
        t.clear_rest(encoder);
        t.copy_depth1(encoder);
        self.draw_terrain(
            device,
            queue,
            encoder,
            size,
            TerrainList::ShadowTranslucent,
            terrain,
        );
        let mut comp = std::mem::take(&mut self.shadow_comp);
        for pass in &mut comp {
            let mut compute = std::mem::take(&mut pass.compute);
            for c in &mut compute {
                self.dispatch(device, queue, encoder, c, size);
            }
            pass.compute = compute;
            if matches!(pass.pipeline, Pipeline::Compute { .. }) {
                self.dispatch(device, queue, encoder, pass, size);
                continue;
            }
            let group = self.bind(device, queue, encoder, pass, size);
            let t = self.shadow_targets.as_ref().expect("shadow pass");
            // Proven full-screen overwrites clear instead of loading stale tile contents.
            let overwrite = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            };
            let mut attachments: SmallVec<[Option<wgpu::RenderPassColorAttachment>; BUFFERS]> =
                SmallVec::new();
            #[cfg(test)]
            let mut pass_loads = Vec::new();
            for &(location, buffer) in &pass.writes {
                let l = location as usize;
                if attachments.len() <= l {
                    attachments.resize(l + 1, None);
                }
                let ops = if pass.can_overwrite(location) {
                    overwrite
                } else {
                    super::pack_shadow::load()
                };
                #[cfg(test)]
                pass_loads.push((pass.name.clone(), location, ops.load));
                attachments[l] = t.color(buffer, true).and_then(|v| attach(v, ops));
            }
            if pass.sink {
                let sink_ops = if pass.viewport.is_none() {
                    overwrite
                } else {
                    super::pack_shadow::load()
                };
                attachments.push(t.sink.as_ref().and_then(|view| attach(view, sink_ops)));
            }
            {
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(&pass.name),
                    color_attachments: &attachments,
                    timestamp_writes: self.timing.as_mut().and_then(|t| t.writes(&pass.name)),
                    ..Default::default()
                });
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                rp.draw(0..6, 0..1);
            }
            drop(attachments);
            #[cfg(test)]
            self.recorded_post_loads.extend(pass_loads);
            if let Some(t) = &mut self.shadow_targets {
                t.main ^= pass.flip;
            }
        }
        self.shadow_comp = comp;
    }

    /// Computes the cache key for the current frame.
    fn compute_shadow_cache_key(&self, frame: &super::Frame) -> ShadowCacheKey {
        let shadow = &self.uniforms.shadow;
        // Use the same logic as shadow_camera to compute the light direction and snapped camera.
        // Use the public shadow_light function which returns the normalized light direction.
        let light = super::pack_uniforms::shadow_light(frame, shadow);
        let light = light.as_dvec3();
        let up = if light.z.abs() > 0.99 {
            DVec3::Y
        } else {
            DVec3::Z
        };
        let rotation = DMat4::look_to_rh(DVec3::ZERO, -light, up);
        let at = rotation.transform_vector3(frame.camera);
        let step = f64::from(shadow.interval);
        let snapped_camera = if step > 0.0 {
            Some((at / step).floor() * step)
        } else {
            Some(at)
        };

        // Hash the shadow settings that affect the shadow map.
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        shadow.resolution.hash(&mut hasher);
        shadow.distance.to_bits().hash(&mut hasher);
        shadow.render_mul.to_bits().hash(&mut hasher);
        shadow.interval.to_bits().hash(&mut hasher);
        shadow.sun_path_rotation.to_bits().hash(&mut hasher);
        shadow.fov.map(|f| f.to_bits()).hash(&mut hasher);
        shadow.near.map(f32::to_bits).hash(&mut hasher);
        shadow.far.map(f32::to_bits).hash(&mut hasher);
        for hf in &shadow.hardware_filtering {
            hf.hash(&mut hasher);
        }
        for color in &shadow.colors {
            format!("{:?}", color.format).hash(&mut hasher);
            color.clear.hash(&mut hasher);
            if let Some(cc) = color.clear_color {
                for c in cc {
                    c.to_bits().hash(&mut hasher);
                }
            }
            color.mipmap.hash(&mut hasher);
        }
        let shadow_settings_hash = hasher.finish();
        let shadow_uniforms_hash = self.shadow_uniforms_hash();

        ShadowCacheKey {
            sun_angle: frame.sky.sun_angle,
            moon_angle: frame.sky.moon_angle,
            snapped_camera,
            shadow_settings_hash,
            shadow_scene_revision: frame.shadow_scene_revision,
            ticks: frame.ticks,
            day_time: frame.pack.day_time,
            shadow_uniforms_hash,
            shadow_lods_hash: self.shadow_lods_hash,
        }
    }

    fn shadow_uniforms_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let passes = self
            .shadow_terrain
            .iter()
            .chain(self.shadow_terrain_cutout.iter())
            .chain(self.shadow_water.iter())
            .chain(self.shadow_comp.iter())
            .chain(
                self.entities
                    .iter()
                    .flat_map(|entities| entities.shadow.iter().flatten()),
            );
        for pass in passes {
            pass.name.hash(&mut hasher);
            for (index, ty, offset) in &pass.uniforms {
                index.hash(&mut hasher);
                ty.hash(&mut hasher);
                offset.hash(&mut hasher);
                let Some(value) = index.and_then(|index| self.uniforms.values.get(index)) else {
                    continue;
                };
                match value {
                    pack_uniforms::Value::F(values) => {
                        0u8.hash(&mut hasher);
                        for value in values {
                            value.to_bits().hash(&mut hasher);
                        }
                    }
                    pack_uniforms::Value::I(values) => {
                        1u8.hash(&mut hasher);
                        values.hash(&mut hasher);
                    }
                }
            }
        }
        hasher.finish()
    }

    /// Runs the pack over the world drawn into `world` (colour) and `world_depth`, then draws
    /// the result onto `screen`. `false` where video memory had no room for what the frame
    /// draws into (`targets.rs`): nothing reached `screen`, and the frame is given up.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::TextureView,
        world_depth: &wgpu::TextureView,
        screen: &wgpu::TextureView,
        frame: &super::Frame,
        inputs: &PackInputs,
        size: [u32; 2],
        window: [u32; 2],
        pages: &[TerrainPage],
        terrain: &mut TerrainDraw<'_>,
    ) -> bool {
        self.run_with_mod_geometry(
            (device, queue, encoder),
            (world, world_depth, screen),
            (frame, inputs),
            (size, window),
            (pages, terrain),
            ModFrame::default(),
        )
    }

    /// Runs the pack with optional mod world geometry (`WorldPrimitives` + `ModPipelines`)
    /// routed through pack targets and compiled `PackBinding` mod programs, and exports pack
    /// depth back to `world_depth` unless the renderer knows it is unused.
    pub fn run_with_mod_geometry(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue, &mut wgpu::CommandEncoder),
        views: (&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView),
        scene: (&super::Frame, &PackInputs),
        extents: ([u32; 2], [u32; 2]),
        geometry: (&[TerrainPage], &mut TerrainDraw<'_>),
        mods: ModFrame<'_>,
    ) -> bool {
        let (device, queue, encoder) = gpu;
        let (world, world_depth, screen) = views;
        let (frame, inputs) = scene;
        let (size, window) = extents;
        let (pages, terrain) = geometry;
        let mod_primitives = mods.primitives;
        if !self.fit(device, queue, size, window) {
            return false;
        }
        self.mod_uniform_store.begin_frame(mods.uniforms);
        self.clear_mod_aux_depths(encoder);
        // Last frame's water patches (or a new texture's zeros) out: depth 1 is no patch.
        if self.water_mask_dirty
            && let Some((_, view)) = self.targets.as_ref().and_then(|t| t.water_mask.as_ref())
        {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack water patches clear"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.water_mask_dirty = false;
        }
        let final_view = self.final_target.as_ref().map(|t| t.view.clone());
        if let Some((layout, ids, rects)) = &self.block_ids {
            // A page that grew has a new buffer.
            self.page_groups
                .retain(|p, (b, s, _)| pages.iter().any(|(q, c, t)| q == p && c == b && s == t));
            for (page, buffer, sources) in pages {
                self.page_groups.entry(*page).or_insert_with(|| {
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Shader pack terrain"),
                        layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: sources.as_ref().unwrap_or(ids).as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: rects.as_entire_binding(),
                            },
                        ],
                    });
                    (buffer.clone(), sources.clone(), group)
                });
            }
        }
        if let Some(t) = &mut self.timing {
            t.begin(device, queue);
        }
        self.uniforms.center_depth_raw = self
            .center_depth
            .get_or_insert_with(|| super::pack_center_depth::CenterDepth::new(device))
            .collect(device);
        self.uniforms.update(frame, inputs, size);
        // `smooth` starts on the first frame that knows the camera's biome.
        self.custom.world_frame(inputs.biome_known);
        self.uniforms.eval_custom(&mut self.custom);
        if self.targets.is_none() {
            return false;
        }
        // Images start the frame cleared, before the shadow pass writes them.
        if let Some(dump) = &mut self.dump {
            dump.read(device);
            dump.copy(device, encoder, &self.images);
        }
        pack_images::clear(
            device,
            encoder,
            &self.images,
            self.gpu.clear,
            &mut self.zeros,
        );
        let Some(targets) = &self.targets else {
            return false;
        };
        // Restore observable history on A without disturbing B (#9009). The world replaces
        // colortex0 below. All pass and coverage analysis was done at pack load.
        let mut restore = self.main & self.history_copies;
        #[cfg(test)]
        {
            self.recorded_history_copies = 0;
        }
        while restore != 0 {
            let b = restore.trailing_zeros() as usize;
            restore &= restore - 1;
            if let Some([a, b_side]) = &targets.color[b] {
                #[cfg(test)]
                {
                    self.recorded_history_copies |= 1 << b;
                }
                encoder.copy_texture_to_texture(
                    b_side.texture().as_image_copy(),
                    a.texture().as_image_copy(),
                    a.texture().size(),
                );
            }
        }
        self.main = 0;
        #[cfg(test)]
        self.recorded_post_loads.clear();
        #[cfg(test)]
        self.recorded_mipmaps.clear();
        let main = |m: u16, i: usize| usize::from(m & 1 << i != 0);
        let view = |m: u16, i: usize, alt: bool| {
            targets.color[i]
                .as_ref()
                .map(|t| &t[main(m, i) ^ usize::from(alt)])
        };

        if !self.shadow_cleared {
            self.shadow_cleared = true;
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack shadow stand-in"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow.0,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
        // Three-channel buffers start out with alpha 1 on both sides: a pass writes the side the
        // frame's clear didn't touch.
        if self.rgb_unset {
            self.rgb_unset = false;
            let start = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            };
            for b in (0..BUFFERS).filter(|&b| self.rgb & 1 << b != 0) {
                for alt in [false, true]
                    .into_iter()
                    .take(1 + usize::from(self.doubled & 1 << b != 0))
                {
                    if let Some(v) = view(self.main, b, alt) {
                        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("Shader pack three-channel start"),
                            color_attachments: &[attach(v, start)],
                            ..Default::default()
                        });
                    }
                }
            }
        }
        let clear_op = |b: usize| {
            let c = self.clears[b].unwrap_or_default();
            wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color {
                    r: c[0].into(),
                    g: c[1].into(),
                    b: c[2].into(),
                    a: c[3].into(),
                }),
                store: wgpu::StoreOp::Store,
            }
        };
        // Overwritten whole: clearing lets a tiled GPU skip loading the old content.
        let overwrite = wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        };
        // Attachments share a size and stay within the device's count and byte limits.
        let limits = device.limits();
        let max_attachments = (limits.max_color_attachments as usize).min(8);
        // The buffers the blit doesn't clear, and the other texture of every cleared buffer.
        let alt_clears = (0..BUFFERS)
            .filter(|&b| self.clears[b].is_some() && self.doubled & 1 << b != 0)
            .filter(|&b| view(self.main, b, true).is_some())
            .map(|b| (b, true));
        let mut by_size: Vec<([u32; 2], Vec<(usize, bool)>)> = Vec::new();
        for (b, alt) in self
            .other_clears
            .iter()
            .map(|&b| (b, false))
            .chain(alt_clears)
        {
            let at = targets.sizes[b];
            match by_size.iter_mut().find(|(s, buffers)| {
                let bytes = buffers
                    .iter()
                    .fold(0, |bytes, &(b, _)| attachment_bytes(bytes, self.formats[b]));
                *s == at
                    && buffers.len() < max_attachments
                    && attachment_bytes(bytes, self.formats[b])
                        <= limits.max_color_attachment_bytes_per_sample
            }) {
                Some((_, l)) => l.push((b, alt)),
                None => by_size.push((at, vec![(b, alt)])),
            }
        }
        for (_, chunk) in &by_size {
            let attachments: Vec<_> = chunk
                .iter()
                .map(|&(b, alt)| attach(view(self.main, b, alt).expect("used buffer"), clear_op(b)))
                .collect();
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack clear"),
                color_attachments: &attachments,
                timestamp_writes: self.timing.as_mut().and_then(|t| t.writes("clear")),
                ..Default::default()
            });
        }

        // The world into colortex0 and depthtex0, flipped to GL's rows, and the clears.
        if let Some(blit) = &self.blit
            && self
                .blit_group
                .as_ref()
                .is_none_or(|g| g.0[0] != *world || g.0[1] != *world_depth)
        {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack world"),
                layout: &blit.1,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(world),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(world_depth),
                    },
                ],
            });
            self.blit_group = Some(([world.clone(), world_depth.clone()], group));
        }
        if let Some(blit) = &self.blit {
            // The blit leaves a three-channel colortex0's alpha at the 1 it starts with.
            let world_ops = if self.rgb & 1 != 0 {
                wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                }
            } else {
                overwrite
            };
            let mut attachments = vec![if holds_floats(self.formats[0]) {
                attach(view(self.main, 0, false).expect("colortex0"), world_ops)
            } else {
                None
            }];
            for &b in &self.blit_clears {
                attachments.push(attach(
                    view(self.main, b, false).expect("used buffer"),
                    clear_op(b),
                ));
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack world"),
                color_attachments: &attachments,
                timestamp_writes: self.timing.as_mut().and_then(|t| t.writes("world")),
                depth_stencil_attachment: self.blit_depth.then_some(
                    wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    },
                ),
                ..Default::default()
            });
            pass.set_pipeline(&blit.0);
            pass.set_bind_group(0, self.blit_group.as_ref().map(|g| &g.1), &[]);
            pass.draw(0..3, 0..1);
        }

        // The world and the clears just rewrote the buffers' first levels.
        self.mips_valid = 0;
        // Initialize storage-backed shadow buffers before setup/begin can access them.
        // A cache hit keeps both the contents and the main/alt mapping from the last draw.
        let shadow_hit =
            frame.shadow_cache && self.shadow_cache_hit(&self.compute_shadow_cache_key(frame));
        if !shadow_hit && let Some(shadow) = &mut self.shadow_targets {
            shadow.begin_frame(encoder);
        }
        let mut passes = std::mem::take(&mut self.passes);
        let mut seen = (false, false);
        let mut shown = false;
        let has_opaque_mod = mod_primitives.is_some_and(|p| p.has_stage_geometry(0, 1))
            || self.mod_passes.iter().any(|m| {
                matches!(
                    m.slot,
                    horizon_shaders::ModPassSlot::AfterSky
                        | horizon_shaders::ModPassSlot::AfterOpaqueGbuffers
                )
            });
        let has_translucent_mod = mod_primitives.is_some_and(|p| p.has_stage_geometry(2, 3))
            || self.mod_passes.iter().any(|m| {
                matches!(
                    m.slot,
                    horizon_shaders::ModPassSlot::AfterTranslucentGbuffers
                        | horizon_shaders::ModPassSlot::AfterWeather
                )
            });
        // A water-only pack still needs the opaque phase to populate requested snapshots.
        let mut terrain_drawn = self.terrain.is_none()
            && self.terrain_cutout.is_none()
            && self.sky.is_none()
            && !self.entities.as_ref().is_some_and(Entities::drawn)
            && self.clouds.is_none()
            && self.lines.is_none()
            && self.hand.is_none()
            && !self.depth1
            && !self.depth2
            && !has_opaque_mod;
        let late_entities = self.entities.as_ref().is_some_and(|e| {
            e.passes
                .iter()
                .zip(e.late)
                .any(|(p, late)| p.is_some() && late)
        });
        let mut water_drawn = self.water.is_none()
            && self.weather.is_none()
            && !late_entities
            && !has_translucent_mod;
        let mut shadow_drawn = false;
        for pass in &mut passes {
            if pass.group == Group::Setup && !self.setup_pending {
                continue;
            }
            let early = matches!(pass.group, Group::Setup | Group::Begin);
            if !early && !shadow_drawn {
                self.run_shadow(device, queue, encoder, terrain, frame, mod_primitives);
                shadow_drawn = true;
            }
            if !terrain_drawn && !early && pass.group != Group::Prepare {
                terrain_drawn = true;
                self.draw_opaque(
                    (device, queue),
                    encoder,
                    size,
                    frame,
                    terrain,
                    mod_primitives,
                );
            }
            // As if the pack didn't have it: no compute stages, flips or stage changes.
            if self.sizes_differ(pass) {
                continue;
            }
            if !water_drawn && matches!(pass.group, Group::Composite | Group::Final) {
                water_drawn = true;
                self.draw_translucent(device, queue, encoder, size, terrain, mod_primitives);
            }
            if pass.group == Group::Deferred && !seen.0 {
                seen.0 = true;
                self.main ^= self.deferred_pre;
            }
            if pass.group == Group::Composite && !seen.1 {
                seen.1 = true;
                self.main ^= self.composite_pre;
            }
            let mut compute = std::mem::take(&mut pass.compute);
            for c in &mut compute {
                self.dispatch(device, queue, encoder, c, size);
            }
            pass.compute = compute;
            if matches!(pass.pipeline, Pipeline::Compute { .. }) {
                self.dispatch(device, queue, encoder, pass, size);
                continue;
            }
            let stale = pass.mipmaps & self.mipped & !self.mips_valid;
            for b in (0..BUFFERS).filter(|b| stale & 1 << b != 0) {
                self.mipmap(encoder, b, &pass.name);
            }
            self.mips_valid |= stale;
            let final_pass = pass.group == Group::Final;
            // A pass writing buffers of a size of their own draws at that size (they share it).
            // `final` draws the picture at the world's size; a copy takes it to the window.
            let out = match pass.writes.first() {
                Some(&(_, b)) => self.targets.as_ref().map_or(size, |t| t.sizes[b]),
                None => size,
            };
            let group = self.bind(device, queue, encoder, pass, out);
            let targets = self.targets.as_ref().expect("resized");
            let view = |i: usize| {
                targets.color[i]
                    .as_ref()
                    .map(|t| &t[usize::from(self.main & 1 << i == 0)])
            };
            let mut attachments: SmallVec<[Option<wgpu::RenderPassColorAttachment>; BUFFERS]> =
                SmallVec::new();
            // Proven full-screen overwrites clear instead of loading stale tile contents
            // (`Color::BLACK` for 3-channel RGB targets to preserve alpha = 1, `Color::TRANSPARENT`
            // for 4-channel targets); blended/partial/discard/viewport passes keep LoadOp::Load.
            let load = wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            };
            let rgb_overwrite = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            };
            #[cfg(test)]
            let mut pass_loads = Vec::new();
            if final_pass {
                attachments.push(attach(final_view.as_ref().unwrap_or(screen), overwrite));
                shown = true;
            } else if pass.sink {
                let sink_ops = if pass.viewport.is_none() {
                    overwrite
                } else {
                    load
                };
                attachments.push(attach(&targets.sink, sink_ops));
            } else {
                for &(location, buffer) in &pass.writes {
                    let l = location as usize;
                    if attachments.len() <= l {
                        attachments.resize(l + 1, None);
                    }
                    let ops = if pass.can_overwrite(location) {
                        if self.rgb & 1 << buffer != 0 {
                            rgb_overwrite
                        } else {
                            overwrite
                        }
                    } else {
                        load
                    };
                    #[cfg(test)]
                    pass_loads.push((pass.name.clone(), location, ops.load));
                    attachments[l] = view(buffer).and_then(|v| attach(v, ops));
                }
            }
            {
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(&pass.name),
                    color_attachments: &attachments,
                    timestamp_writes: self.timing.as_mut().and_then(|t| t.writes(&pass.name)),
                    ..Default::default()
                });
                rp.set_pipeline(pass.render());
                pass.bind_render_groups(&mut rp, &group, &self.buffers);
                if let Some(scale) = pass.viewport {
                    let [x, y, w, h] = viewport(out, scale);
                    rp.set_viewport(x, y, w, h, 0.0, 1.0);
                }
                rp.draw(0..6, 0..1);
            }
            drop(attachments);
            #[cfg(test)]
            self.recorded_post_loads.extend(pass_loads);
            self.main ^= pass.flip;
            self.mips_valid &= !pass.written;
        }
        self.passes = passes;
        self.setup_pending = false;
        if !shadow_drawn {
            self.run_shadow(device, queue, encoder, terrain, frame, mod_primitives);
        }
        if !terrain_drawn {
            self.draw_opaque(
                (device, queue),
                encoder,
                size,
                frame,
                terrain,
                mod_primitives,
            );
        }
        if !water_drawn {
            self.draw_translucent(device, queue, encoder, size, terrain, mod_primitives);
        }
        if !mods.skip_depth_export {
            self.export_depth_to_world(device, encoder, world_depth);
        }
        let targets = self.targets.as_ref().expect("resized");
        // depthtex0 as the frame leaves it, for next frames' `centerDepthSmooth`.
        if let Some(center) = &mut self.center_depth {
            center.copy(device, encoder, &targets.depth_texture);
        }
        let view = |m: u16, i: usize, alt: bool| {
            targets.color[i]
                .as_ref()
                .map(|t| &t[main(m, i) ^ usize::from(alt)])
        };
        // Without `final`, colortex0 holds floats (`new` refuses an integer one).
        if !shown {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack colortex0"),
                layout: &self.copy.1,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            view(self.main, 0, false).expect("colortex0"),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear),
                    },
                ],
            });
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack colortex0"),
                color_attachments: &[attach(screen, overwrite)],
                ..Default::default()
            });
            rp.set_pipeline(&self.copy.0);
            rp.set_bind_group(0, &group, &[]);
            rp.draw(0..3, 0..1);
        } else if let Some(picture) = &final_view {
            // The picture at the world's size onto the window: one upscale, smoothly.
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack final"),
                layout: &self.upscale.1,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(picture),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear),
                    },
                ],
            });
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack final"),
                color_attachments: &[attach(screen, overwrite)],
                timestamp_writes: self.timing.as_mut().and_then(|t| t.writes("final copy")),
                ..Default::default()
            });
            rp.set_pipeline(&self.upscale.0);
            rp.set_bind_group(0, &group, &[]);
            rp.draw(0..3, 0..1);
        }
        true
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
mod tests {
    use super::*;
    use wgpu::TextureFormat as T;

    #[test]
    fn shadow_cache_key_tracks_world_and_time_changes() {
        let key = ShadowCacheKey {
            sun_angle: 0.0,
            moon_angle: 180.0,
            snapped_camera: Some(DVec3::ZERO),
            shadow_settings_hash: 1,
            shadow_scene_revision: (2, 3),
            ticks: 4,
            day_time: 5,
            shadow_uniforms_hash: 6,
            shadow_lods_hash: 7,
        };

        assert_ne!(
            key,
            ShadowCacheKey {
                shadow_scene_revision: (8, 3),
                ..key
            }
        );
        assert_ne!(key, ShadowCacheKey { day_time: 9, ..key });
        assert_ne!(
            key,
            ShadowCacheKey {
                shadow_uniforms_hash: 10,
                ..key
            }
        );
        assert_ne!(
            key,
            ShadowCacheKey {
                shadow_lods_hash: 11,
                ..key
            }
        );
    }

    /// Two textures with a sampler each become two textures sharing one sampler variable.
    #[test]
    fn samplers_of_a_kind_share_one_variable() {
        let mut module = naga::front::wgsl::parse_str(
            "@group(0) @binding(1) var a: texture_2d<f32>;\n\
             @group(0) @binding(2) var sa: sampler;\n\
             @group(0) @binding(3) var b: texture_2d<f32>;\n\
             @group(0) @binding(4) var sb: sampler;\n\
             @fragment fn main() -> @location(0) vec4<f32> {\n\
             return textureSample(a, sa, vec2(0.5)) + textureSample(b, sb, vec2(0.5));\n}\n",
        )
        .unwrap();
        share_samplers(&mut module, &HashMap::from([(2, 2), (4, 2)]));
        let info = naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&module)
            .unwrap();
        let used: Vec<u32> = module
            .global_variables
            .iter()
            .filter(|(h, _)| !info.get_entry_point(0)[*h].is_empty())
            .filter_map(|(_, g)| g.binding.as_ref().map(|b| b.binding))
            .collect();
        assert_eq!(used, [1, 2, 3]);
    }

    /// A pack's pipelines are made together on several threads: each lands in its pass's slot,
    /// and one wgpu refuses comes back by name (the pack is then built a program at a time).
    #[test]
    fn pipelines_compile_together_and_a_refused_one_is_named() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let layout = device.create_pipeline_layout(&Default::default());
        let module = |source: &str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let job = |label: &str, module: wgpu::ShaderModule| {
            let slot = Slot::default();
            let job = ComputeJob {
                label: label.into(),
                layout: layout.clone(),
                module,
            };
            (slot.clone(), Job::Compute(slot, job))
        };
        let plain = "@compute @workgroup_size(1) fn main() {}";
        let go = std::sync::atomic::AtomicBool::new(false);
        let (slots, jobs): (Vec<_>, Vec<_>) = (0..12)
            .map(|i| job(&format!("composite{i}"), module(plain)))
            .unzip();
        // Cancelled before it starts: nothing is made (`new` then drops the pack).
        assert_eq!(compile(&device, &jobs, &true.into()), None);
        assert!(slots.iter().all(|s| s.get().is_none()));
        assert_eq!(compile(&device, &jobs, &go), None);
        assert!(slots.iter().all(|s| s.get().is_some()));
        // A binding the layout doesn't have: wgpu refuses the pipeline.
        let bound = "@group(0) @binding(0) var<storage, read_write> b: array<u32>;\n\
                     @compute @workgroup_size(1) fn main() { b[0] = 1u; }";
        let (_, bad) = job("deferred3", module(bound));
        let (slots, mut jobs): (Vec<_>, Vec<_>) =
            (0..4).map(|i| job(&format!("c{i}"), module(plain))).unzip();
        jobs.insert(2, bad);
        let (program, _why) = compile(&device, &jobs, &go).expect("the pipeline is refused");
        assert_eq!(program, "deferred3");
        // The refusal stops none of the others: they are all made.
        assert!(slots.iter().all(|s| s.get().is_some()));
    }

    /// #3525: naga's SPIR-V writer panicked on Photon's gbuffers programs as the pipeline was
    /// made. Such a panic skips the pass, as a validation error does, and the device goes on.
    #[test]
    fn a_shader_compiler_panic_skips_the_pass() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let failed = checked(&device, || -> wgpu::Buffer {
            panic!("internal error: entered unreachable code: Expression [89] is not cached!")
        });
        let error = failed.expect_err("the panic comes back as an error");
        assert!(error.contains("Expression [89] is not cached!"), "{error}");
        let buffer = |usage| {
            checked(&device, || {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: 16,
                    usage,
                    mapped_at_creation: false,
                })
            })
        };
        // The device still makes things, and its errors still come back.
        assert!(buffer(wgpu::BufferUsages::UNIFORM).is_ok());
        assert!(buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE).is_err());
    }

    /// `texture.composite.colortex0` stands in for buffer 0 in composite programs until one of
    /// them flips that buffer; later ones, and `final`, read the buffer (Super Duper Vanilla,
    /// Bliss, SEUS PTGI HRR). Another stage's flips don't release it.
    #[test]
    fn a_custom_texture_over_a_buffer_ends_when_its_stage_flips_it() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let textures = [pack_textures::PackTexture {
            stage: "composite".into(),
            name: "colortex0".into(),
            dimension: wgpu::TextureViewDimension::D2,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            blur: false,
            clamp: false,
            png: false,
            image: pack_textures::Image::Atlas,
        }];
        let interface = horizon_shaders::Interface {
            uniform_size: 48,
            initial_values: vec![0; 48],
            uniforms: Vec::new(),
            samplers: vec![horizon_shaders::Sampler {
                name: "colortex0".into(),
                ty: "sampler2D".into(),
                binding: 1,
            }],
            outputs: vec![0],
            draw: false,
            images: Vec::new(),
            buffers: Vec::new(),
        };
        let buffers = pack_images::Buffers::new(
            &device,
            Default::default(),
            Default::default(),
            wgpu::ShaderStages::FRAGMENT,
        );
        let stand_ins = std::cell::RefCell::new(Vec::new());
        let pack = Resources {
            textures: &textures,
            images: &[],
            left_out: &[],
            buffers: &buffers,
            indices: None,
            gpu: Gpu::of(&adapter, device.features()),
            storable: 0,
            shadow_storable: 0,
            shadow_colors: 0b11,
            unblendable: Vec::new(),
            rgb: 0,
            packed: [None; BUFFERS],
            released: std::cell::Cell::new(("", 0)),
            stand_ins: &stand_ins,
            shadow_linear: 0,
            jobs: None,
            mod_depth_samplers: &[],
            mod_uniforms: &mod_bindings::ModUniformStore::default(),
        };
        let reads = |group: Group| {
            let (_, samplers, ..) = bindings(
                device.features(),
                &interface,
                "composite",
                group,
                &[1],
                None,
                &[T::Rgba8Unorm; BUFFERS],
                None,
                &mut Vec::new(),
                &pack,
            )
            .expect("the pass is kept");
            samplers[0].source
        };
        assert!(reads(Group::Composite) == Source::Atlas);
        pack.released.set(("deferred", 1));
        assert!(reads(Group::Composite) == Source::Atlas);
        pack.released.set(("composite", 1));
        assert!(reads(Group::Composite) == Source::Color(0));
        assert!(reads(Group::Final) == Source::Color(0));
    }

    /// Iris 1.11.7 (a probe pack of ours, #9064) didn't bind a PNG under
    /// `texture.<stage>.<name>` when `name` was a name of the pack's own, no sampler of the
    /// game's; a raw texture there, a PNG over `gaux2` or `noisetex`, and a `customTexture` PNG
    /// were bound.
    #[test]
    fn a_png_under_a_name_of_its_own_is_not_bound() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let texture = |stage: &str, name: &str, png: bool| pack_textures::PackTexture {
            stage: stage.into(),
            name: name.into(),
            dimension: wgpu::TextureViewDimension::D2,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            blur: !png,
            clamp: !png,
            png,
            image: pack_textures::Image::Atlas,
        };
        let textures = [
            texture("composite", "tp", true),
            texture("composite", "tr", false),
            texture("composite", "gaux2", true),
            texture("composite", "noisetex", true),
            texture(horizon_shaders::EVERY_STAGE, "cp", true),
        ];
        let names = ["tp", "tr", "gaux2", "noisetex", "cp"];
        let interface = horizon_shaders::Interface {
            uniform_size: 48,
            uniforms: Vec::new(),
            samplers: names
                .iter()
                .zip(1..)
                .map(|(name, k)| horizon_shaders::Sampler {
                    name: (*name).into(),
                    ty: "sampler2D".into(),
                    binding: 2 * k - 1,
                })
                .collect(),
            outputs: vec![0],
            draw: false,
            images: Vec::new(),
            buffers: Vec::new(),
            initial_values: vec![0; 48],
        };
        let buffers = pack_images::Buffers::new(
            &device,
            Default::default(),
            Default::default(),
            wgpu::ShaderStages::FRAGMENT,
        );
        let stand_ins = std::cell::RefCell::new(Vec::new());
        let pack = Resources {
            textures: &textures,
            images: &[],
            left_out: &[],
            buffers: &buffers,
            indices: None,
            gpu: Gpu::of(&adapter, device.features()),
            storable: 0,
            shadow_storable: 0,
            shadow_colors: 0b11,
            unblendable: Vec::new(),
            rgb: 0,
            released: std::cell::Cell::new(("", 0)),
            stand_ins: &stand_ins,
            shadow_linear: 0,
            jobs: None,
            packed: [None; BUFFERS],
            mod_depth_samplers: &[],
            mod_uniforms: &mod_bindings::ModUniformStore::default(),
        };
        let (_, samplers, ..) = bindings(
            device.features(),
            &interface,
            "final",
            Group::Final,
            &[0],
            None,
            &[T::Rgba8Unorm; BUFFERS],
            None,
            &mut Vec::new(),
            &pack,
        )
        .expect("the pass is kept");
        let read: Vec<Source> = samplers.iter().map(|b| b.source).collect();
        assert!(
            read == [
                Source::Dummy,
                Source::Atlas,
                Source::Atlas,
                Source::Atlas,
                Source::Atlas
            ]
        );
    }

    /// Iris 1.11.7 runs a program whose image no `image.*` gives, and its loads read zero
    /// (observed with a probe pack). Its pass is kept, the image bound to a stand-in of its
    /// declared format, zero again before each pass even after one stored into it.
    #[test]
    fn an_image_without_an_entry_reads_zero() {
        let _gpu = crate::gfx::test_gpu::lock();
        use wgpu::TextureViewDimension as D;
        let Some((adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let image = |name: &str, ty: &str, format: &str, binding| horizon_shaders::Image {
            name: name.into(),
            ty: ty.into(),
            format: format.into(),
            access: String::new(),
            binding,
            before: None,
        };
        let interface = horizon_shaders::Interface {
            uniform_size: 48,
            initial_values: vec![0; 48],
            uniforms: Vec::new(),
            samplers: Vec::new(),
            outputs: vec![0],
            draw: false,
            images: vec![
                image("mask", "uimage3D", "r32ui", 1),
                image("other", "uimage3D", "r32ui", 2),
                image("flat", "image2D", "rgba8", 3),
            ],
            buffers: Vec::new(),
        };
        let buffers = pack_images::Buffers::new(
            &device,
            Default::default(),
            Default::default(),
            wgpu::ShaderStages::FRAGMENT,
        );
        let stand_ins = std::cell::RefCell::new(Vec::new());
        let pack = Resources {
            textures: &[],
            images: &[],
            left_out: &[],
            buffers: &buffers,
            indices: None,
            gpu: Gpu::of(&adapter, device.features()),
            storable: 0,
            shadow_storable: 0,
            shadow_colors: 0b11,
            unblendable: Vec::new(),
            rgb: 0,
            packed: [None; BUFFERS],
            released: std::cell::Cell::new(("", 0)),
            stand_ins: &stand_ins,
            shadow_linear: 0,
            jobs: None,
            mod_depth_samplers: &[],
            mod_uniforms: &mod_bindings::ModUniformStore::default(),
        };
        let mut notes = Vec::new();
        let (.., images) = bindings(
            device.features(),
            &interface,
            "composite",
            Group::Composite,
            &[0],
            None,
            &[T::Rgba8Unorm; BUFFERS],
            None,
            &mut notes,
            &pack,
        )
        .expect("the pass is kept");
        assert!(
            images
                == [
                    (1, Image::StandIn(T::R32Uint, D::D3)),
                    (2, Image::StandIn(T::R32Uint, D::D3)),
                    (3, Image::StandIn(T::Rgba8Unorm, D::D2)),
                ]
        );
        assert_eq!(notes.len(), 3, "{notes:?}");
        // One stand-in for each format and dimension.
        let made = pack_images::stand_ins(&device, stand_ins.take());
        assert_eq!(made.len(), 2);
        let mask = pack_images::stand_in(&made, T::R32Uint, D::D3).expect("made");
        let texture = mask.view.texture();
        queue.write_texture(
            texture.as_image_copy(),
            &7u32.to_le_bytes(),
            wgpu::TexelCopyBufferLayout::default(),
            texture.size(),
        );
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        mask.clear(&mut encoder);
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout::default(),
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(&read.slice(..).get_mapped_range().unwrap()[..], &[0; 4]);
    }

    /// `scale.composite2 = 0.25 0.5 0.25` on a 1280×720 picture: Iris 1.11.7 draws x 640..960
    /// and GL y 180..360 (a probe pack of our own). Rows are GL's here, so that is rows 180..360.
    #[test]
    fn a_scaled_pass_draws_its_part_from_gl_s_corner() {
        assert_eq!(
            viewport([1280, 720], [0.25, 0.5, 0.25]),
            [640.0, 180.0, 320.0, 180.0]
        );
        assert_eq!(
            viewport([1280, 720], [0.5, 0.0, 0.0]),
            [0.0, 0.0, 640.0, 360.0]
        );
        // Whole pixels, at least one, and never past the buffer's edge.
        assert_eq!(viewport([5, 3], [0.5, 0.0, 0.0]), [0.0, 0.0, 2.0, 1.0]);
        assert_eq!(viewport([4, 4], [0.01, 0.0, 0.0]), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(
            viewport([100, 100], [1.0, 0.5, 0.75]),
            [50.0, 75.0, 50.0, 25.0]
        );
    }

    /// `blend.<program>` of a composite program blends its output onto what the buffer's side
    /// holds (Iris 1.11.7, probed: 0.25 over 0.75 with SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO and
    /// a source alpha of 0.25 reads 0.625).
    #[test]
    fn a_composite_program_blends_onto_its_buffer() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        // A pass's pipeline layout has six bind group slots.
        let desc = wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        };
        let Some((device, queue)) = crate::gfx::test_gpu::request_device(&adapter, &desc) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("hz-composite-blend-{}", std::process::id()));
        let shaders = dir.join("shaders");
        std::fs::create_dir_all(&shaders).unwrap();
        let file = |name: &str, text: &str| std::fs::write(shaders.join(name), text).unwrap();
        file(
            "composite.vsh",
            "#version 120\nvoid main() { gl_Position = ftransform(); }\n",
        );
        file(
            "composite.fsh",
            "#version 120\n/* DRAWBUFFERS:3 */\n\
             void main() { gl_FragData[0] = vec4(0.25, 0.25, 1.0, 0.25); }\n",
        );
        let pack = horizon_shaders::Pack::open(&dir).unwrap();
        let properties = horizon_shaders::Properties::parse(
            "blend.composite = SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n",
            &horizon_shaders::Macros::default(),
        );
        let mut post = horizon_shaders::load_post(
            &pack,
            "",
            &properties,
            &horizon_shaders::Macros::standard(),
            &Default::default(),
        );
        std::fs::remove_dir_all(&dir).unwrap();
        let program = post.programs.remove(0);
        let buffers = pack_images::Buffers::new(
            &device,
            Default::default(),
            Default::default(),
            wgpu::ShaderStages::FRAGMENT,
        );
        let stand_ins = std::cell::RefCell::new(Vec::new());
        let pack = Resources {
            textures: &[],
            images: &[],
            left_out: &[],
            buffers: &buffers,
            indices: None,
            gpu: Gpu::of(&adapter, device.features()),
            storable: 0,
            shadow_storable: 0,
            shadow_colors: 0b11,
            unblendable: Vec::new(),
            rgb: 0,
            packed: [None; BUFFERS],
            released: std::cell::Cell::new(("", 0)),
            stand_ins: &stand_ins,
            shadow_linear: 0,
            jobs: None,
            mod_depth_samplers: &[],
            mod_uniforms: &mod_bindings::ModUniformStore::default(),
        };
        let draws = DrawUniforms::new(&device);
        let mut notes = Vec::new();
        let pass = build_pass(
            &device,
            program,
            &[T::Rgba8Unorm; BUFFERS],
            None,
            T::Rgba8Unorm,
            &mut notes,
            None,
            &[],
            &draws.layout,
            &pack,
            ExtraPipeline::None,
        )
        .unwrap_or_else(|| panic!("the pass builds: {notes:?}"));
        // colortex3 holds (0.75, 0.5, 0.25, 0.5) before the pass.
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 64,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: T::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let head = [64.0f32, 1.0, 1.0 / 64.0, 1.0];
        queue.write_buffer(&pass.ubo, 0, bytemuck::cast_slice(&head));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pass.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: pass.ubo.as_entire_binding(),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let before = wgpu::Color {
            r: 0.75,
            g: 0.5,
            b: 0.25,
            a: 0.5,
        };
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[attach(
                &view,
                wgpu::Operations {
                    load: wgpu::LoadOp::Clear(before),
                    store: wgpu::StoreOp::Store,
                },
            )],
            ..Default::default()
        });
        {
            // Loaded, as `PackPost::render` attaches a buffer a composite pass writes.
            let load = wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            };
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[attach(&view, load)],
                ..Default::default()
            });
            rp.set_pipeline(pass.render());
            rp.set_bind_group(0, &group, &[]);
            rp.draw(0..6, 0..1);
        }
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout::default(),
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let texel: Vec<u8> = read.slice(..).get_mapped_range().unwrap()[..4].to_vec();
        // rgb = 0.25 × src + 0.75 × dst, alpha = the source's.
        let expected = [0.625, 0.4375, 0.4375, 0.25].map(|v: f32| v * 255.0);
        for (got, want) in texel.iter().zip(expected) {
            assert!(
                (f32::from(*got) - want).abs() <= 1.0,
                "{texel:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn pack_formats_map_to_renderable_ones() {
        let f = |name| texture_format(Format::parse(name).unwrap(), wgpu::Features::empty());
        assert_eq!(f("RGBA"), T::Rgba8Unorm);
        assert_eq!(f("RGB8"), T::Rgba8Unorm, "no three-channel formats in wgpu");
        assert_eq!(f("RG16F"), T::Rg16Float);
        assert_eq!(f("R32F"), T::R32Float);
        assert_eq!(f("RGB10_A2"), T::Rgb10a2Unorm);
        assert_eq!(f("R32UI"), T::R32Uint);
        assert_eq!(f("RGBA16"), T::Rgba16Float, "16-bit norm needs a feature");
        assert_eq!(f("RGBA8_SNORM"), T::Rgba16Float, "snorm is not renderable");
        assert_eq!(f("R11F_G11F_B10F"), T::Rgba16Float);
        let all = wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
            | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
            | wgpu::Features::RG11B10UFLOAT_RENDERABLE;
        let g = |name| texture_format(Format::parse(name).unwrap(), all);
        assert_eq!(g("RGBA16"), T::Rgba16Unorm);
        assert_eq!(g("R11F_G11F_B10F"), T::Rg11b10Ufloat);
    }

    #[test]
    fn float_targets_fall_back_when_not_renderable() {
        let all = |_| true;
        assert_eq!(renderable_float(T::Rgba32Float, all), T::Rgba32Float);
        // OpenGL without GL_EXT_color_buffer_float: only half floats render.
        let half_only = |f: T| matches!(f, T::R16Float | T::Rg16Float | T::Rgba16Float);
        assert_eq!(renderable_float(T::Rgba32Float, half_only), T::Rgba16Float);
        assert_eq!(renderable_float(T::Rg32Float, half_only), T::Rg16Float);
        assert_eq!(renderable_float(T::R32Float, half_only), T::R16Float);
        assert_eq!(renderable_float(T::Rgba16Float, half_only), T::Rgba16Float);
        // Neither renders: the 8-bit last resort.
        assert_eq!(renderable_float(T::Rgba32Float, |_| false), T::Rgba8Unorm);
        assert_eq!(renderable_float(T::Rg16Float, |_| false), T::Rgba8Unorm);
        // Other formats are never replaced.
        assert_eq!(renderable_float(T::Rgba8Uint, |_| false), T::Rgba8Uint);
        assert_eq!(
            renderable_float(T::Rgb10a2Unorm, |_| false),
            T::Rgb10a2Unorm
        );
    }

    #[test]
    fn an_image_is_made_in_its_layout_qualifiers_format() {
        // `image.x = … RGB10_A2 …` read through `layout(rgb10_a2) image2D x`.
        for q in [
            "rgba32f",
            "rgba16f",
            "rg16f",
            "r11f_g11f_b10f",
            "r32f",
            "rgba16",
            "rgb10_a2",
            "rgba8",
            "rg8",
            "r16",
            "rgba16_snorm",
            "rgba8_snorm",
            "r8_snorm",
            "rgba32i",
            "r16i",
            "rgb10_a2ui",
            "rgba8ui",
            "r32ui",
        ] {
            let def = Format::parse(q).unwrap();
            assert_eq!(Some(pack_images::format(def, true)), image_format(q), "{q}");
        }
    }

    #[test]
    fn samplers_read_custom_textures_of_their_type() {
        use wgpu::TextureSampleType as T;
        let float = T::Float { filterable: true };
        assert!(fits("sampler2D", float));
        assert!(fits("sampler3D", float));
        assert!(fits("isampler2D", T::Sint));
        assert!(fits("usampler1D", T::Uint));
        assert!(!fits("sampler2D", T::Uint));
        assert!(!fits("isampler2D", float));
        assert!(!fits("sampler2DShadow", float));
    }

    #[test]
    fn sampler_names() {
        let main = |n| source(n, false, false, false);
        assert!(main("gaux1") == Source::Color(4));
        assert!(main("gdepthtex") == Source::Depth);
        assert!(main("depthtex1") == Source::Depth1);
        assert!(main("depthtex2") == Source::Depth2);
        assert!(main("normals") == Source::Normals);
        assert!(main("specular") == Source::Specular);
        assert!(main("noisetex") == Source::Noise);
        // Without the shadow pass, the shadow buffers are stand-ins.
        assert!(main("shadowcolor0") == Source::Dummy);
        assert!(main("shadowtex0") == Source::Dummy);
        // With it: shadowcolor n is buffer n of the shadow programs, `shadow` is shadowtex1
        // beside `watershadow` (6.3), and colortex is not theirs.
        assert!(source("shadowcolor", false, true, false) == Source::ShadowColor(0));
        assert!(source("shadowcolor1", true, true, false) == Source::Color(1));
        assert!(source("colortex1", true, true, false) == Source::Dummy);
        assert!(source("shadow", false, true, false) == Source::ShadowDepth(0, false));
        assert!(source("shadow", false, true, true) == Source::ShadowDepth(1, false));
        assert!(source("watershadow", false, true, true) == Source::ShadowDepth(0, false));
        assert!(source("shadowtex1HW", false, true, false) == Source::ShadowDepth(1, true));
    }

    #[test]
    fn beacon_beam_draws_in_pre_water_phase() {
        use super::super::pack_entities::{BEAM, ENTITY, PARTICLE_TRANSLUCENT};
        // Beacon beam is scheduled after deferred (`late == true`), but must draw in `PreWater`
        // before translucent water writes depth (#20345).
        assert!(PackPost::entity_in_phase(BEAM, true, EntityPhase::PreWater));
        assert!(!PackPost::entity_in_phase(BEAM, true, EntityPhase::Late));
        assert!(!PackPost::entity_in_phase(BEAM, true, EntityPhase::Early));
        assert!(PackPost::entity_in_phase(ENTITY, false, EntityPhase::Early));
        assert!(PackPost::entity_in_phase(
            PARTICLE_TRANSLUCENT,
            true,
            EntityPhase::Late
        ));
    }

    /// `separateEntityDraws` moves translucent entities after deferred, still before the water
    /// that would hide a swimming player.
    #[test]
    fn late_translucent_entities_draw_before_water() {
        use super::super::pack_entities::TRANSLUCENT;
        let phases = |late| {
            [EntityPhase::Early, EntityPhase::PreWater, EntityPhase::Late]
                .map(|phase| PackPost::entity_in_phase(TRANSLUCENT, late, phase))
        };
        assert_eq!(phases(false), [true, false, false]);
        assert_eq!(phases(true), [false, true, false]);
    }

    #[test]
    fn beacon_beam_pre_water_phase_remains_visible_behind_translucent_water_gpu() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let wgsl = "
            struct VsOut {
                @builtin(position) pos: vec4<f32>,
                @location(0) color: vec4<f32>,
            };
            @vertex fn vs_beam_far(@builtin(vertex_index) i: u32) -> VsOut {
                let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                return VsOut(vec4(p[i], 0.8, 1.0), vec4(1.0, 1.0, 1.0, 1.0));
            }
            @vertex fn vs_water_near(@builtin(vertex_index) i: u32) -> VsOut {
                let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                return VsOut(vec4(p[i], 0.3, 1.0), vec4(0.0, 0.25, 1.0, 0.5));
            }
            @vertex fn vs_glow_near(@builtin(vertex_index) i: u32) -> VsOut {
                let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                return VsOut(vec4(p[i], 0.3, 1.0), vec4(1.0, 0.0, 0.0, 0.5));
            }
            @vertex fn vs_core_near(@builtin(vertex_index) i: u32) -> VsOut {
                let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                return VsOut(vec4(p[i], 0.3, 1.0), vec4(1.0, 0.0, 0.0, 1.0));
            }
            @vertex fn vs_water_far(@builtin(vertex_index) i: u32) -> VsOut {
                let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                return VsOut(vec4(p[i], 0.8, 1.0), vec4(0.0, 0.0, 1.0, 1.0));
            }
            @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
                return in.color;
            }
        ";
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let make_pipeline = |vs: &str, depth_write: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        // The beam program's own pipeline writes depth (the core); its `no_depth_write` one
        // (the glow, `Draw::no_depth_write`) does not.
        let beam_far = make_pipeline("vs_beam_far", true);
        let water_near = make_pipeline("vs_water_near", true);
        let core_near = make_pipeline("vs_core_near", true);
        let glow_near = make_pipeline("vs_glow_near", false);
        let water_far = make_pipeline("vs_water_far", true);

        let render = |steps: &[TranslucentStep],
                      beam: &wgpu::RenderPipeline,
                      water: &wgpu::RenderPipeline| {
            let color = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let depth = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 256,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let color_view = color.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                for &step in steps {
                    match step {
                        TranslucentStep::PreWaterEntities
                            if PackPost::entity_in_phase(
                                super::super::pack_entities::BEAM,
                                true,
                                EntityPhase::PreWater,
                            ) =>
                        {
                            rp.set_pipeline(beam);
                            rp.draw(0..3, 0..1);
                        }
                        TranslucentStep::LateEntities
                            if PackPost::entity_in_phase(
                                super::super::pack_entities::BEAM,
                                true,
                                EntityPhase::Late,
                            ) =>
                        {
                            rp.set_pipeline(beam);
                            rp.draw(0..3, 0..1);
                        }
                        TranslucentStep::WaterTerrain => {
                            rp.set_pipeline(water);
                            rp.draw(0..3, 0..1);
                        }
                        _ => {}
                    }
                }
            }
            enc.copy_texture_to_buffer(
                color.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([enc.finish()]);
            let slice = readback.slice(..4);
            slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let data = slice.get_mapped_range().unwrap();
            [data[0], data[1], data[2], data[3]]
        };

        // Pre-fix order (water before beam): water depth (0.3) occludes beam (0.8), leaving R == 0.
        let post_water = render(
            &[
                TranslucentStep::WaterTerrain,
                TranslucentStep::PreWaterEntities,
            ],
            &beam_far,
            &water_near,
        );
        assert_eq!(post_water[0], 0);
        // Production scheduling (`TRANSLUCENT_STEPS` + `entity_in_phase`): underwater beam is visible.
        let pre_water = render(&TRANSLUCENT_STEPS, &beam_far, &water_near);
        assert!(
            pre_water[0] >= 120,
            "expected underwater beam red channel, got {pre_water:?}"
        );
        // Farther water (`z = 0.8`) behind the opaque core (`z = 0.3`) stays hidden: the core
        // keeps its depth, as `RenderTypes.beaconBeam(false)` does.
        let behind_core = render(&TRANSLUCENT_STEPS, &core_near, &water_far);
        assert_eq!(
            behind_core,
            [255, 0, 0, 255],
            "water behind the beam's core"
        );
        // Behind the glow it still shows: the glow writes no depth (`beaconBeam(true)`).
        let behind_glow = render(&TRANSLUCENT_STEPS, &glow_near, &water_far);
        assert!(
            behind_glow[2] >= 250,
            "expected farther water blue channel behind the glow, got {behind_glow:?}"
        );
    }
}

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
